//! Texts about tasks. Port of `src/components/taskLabels.ts`.

use std::collections::BTreeMap;

use crate::handoff::is_limit_error;
use crate::team::{MergeState, TaskInfo, TaskStatus, TaskUsage, Team};

const LIMIT_FAILED_LABEL: &str = mark!("Stopped by usage limit");
const DISCARDED_EMPTY_LABEL: &str = mark!("Cleared with no changes");
const DISCARDED_CHANGES_LABEL: &str = mark!("Changes discarded");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskTone {
    Run,
    /// Waits for the user.
    Wait,
    /// Waits for another task.
    Lock,
    Done,
    Fail,
    /// Ended by a usage limit.
    Warn,
    Idle,
}

fn status_badge(status: TaskStatus) -> (&'static str, TaskTone) {
    match status {
        TaskStatus::Queued => (t!("Queued"), TaskTone::Lock),
        TaskStatus::Starting => (t!("Starting"), TaskTone::Run),
        TaskStatus::WaitingLock => (t!("Waiting"), TaskTone::Lock),
        TaskStatus::Running => (t!("Running"), TaskTone::Run),
        TaskStatus::Done => (t!("Done"), TaskTone::Done),
        TaskStatus::Failed => (t!("Failed"), TaskTone::Fail),
        TaskStatus::Cancelled => (t!("Stopped"), TaskTone::Lock),
    }
}

fn is_limit_failed(task: &TaskInfo) -> bool {
    if task.status != TaskStatus::Failed {
        return false;
    }
    let error = task.error.as_deref().filter(|s| !s.is_empty());
    if task.limit_hit {
        // Reassigned earlier for a limit, then failed for another reason.
        if !task.reassigned.is_empty()
            && let Some(err) = error
        {
            return is_limit_error(err);
        }
        return true;
    }
    error.is_some_and(is_limit_error)
}

fn merge_progress(task: &TaskInfo) -> Option<String> {
    let merged = task.merged.len();
    if merged == 0 {
        return None;
    }
    if !task.changes.is_empty() {
        Some(t!("{merged} merged · {left} left", merged, left = task.changes.len()))
    } else {
        Some(t!("{merged} merged", merged))
    }
}

fn merge_line(task: &TaskInfo, lead_busy: bool) -> Option<String> {
    if !task.isolated {
        return None;
    }
    let progress = merge_progress(task);
    let text = match task.merge_state {
        Some(MergeState::Pending) => {
            let head = progress.unwrap_or_else(|| tn!(task.changes.len(), "{n} file changed", "{n} files changed"));
            let tail = if lead_busy { t!("Reviewing merge") } else { t!("Waiting to merge") };
            format!("{head} · {tail}")
        }
        Some(MergeState::Merged) => t!("Merged into the workspace").to_owned(),
        Some(MergeState::Conflict) => {
            if task.can_review() {
                tn!(task.conflicts.len(), "{n} conflict · {progress}", "{n} conflicts · {progress}", progress = progress.unwrap_or_default())
            } else {
                tn!(task.conflicts.len(), "{n} conflict · resolve it in the workspace", "{n} conflicts · resolve them in the workspace")
            }
        }
        Some(MergeState::Discarded) => {
            if task.changes.is_empty() {
                baton_i18n::text(DISCARDED_EMPTY_LABEL).to_owned()
            } else if progress.is_some() {
                tn!(task.merged.len(), "{n} merged · the rest discarded", "{n} merged · the rest discarded")
            } else {
                baton_i18n::text(DISCARDED_CHANGES_LABEL).to_owned()
            }
        }
        Some(MergeState::None) => t!("No files changed").to_owned(),
        None => t!("Running in a separate folder").to_owned(),
    };
    Some(text)
}

/// Badge of a task row. `waiting`: the task asks for a permission.
pub fn task_badge(task: &TaskInfo, waiting: bool) -> (&'static str, TaskTone) {
    if waiting {
        return (t!("Needs permission"), TaskTone::Wait);
    }
    if is_limit_failed(task) {
        return (baton_i18n::text(LIMIT_FAILED_LABEL), TaskTone::Warn);
    }
    status_badge(task.status)
}

/// Second line of a task row.
pub fn task_sub_line(task: &TaskInfo, lead_busy: bool) -> String {
    if task.status == TaskStatus::WaitingLock {
        return t!("Waiting for another task that is editing files").to_owned();
    }
    if is_limit_failed(task) {
        if task.isolated
            && matches!(
                task.merge_state,
                Some(
                    MergeState::Discarded
                        | MergeState::Pending
                        | MergeState::Merged
                        | MergeState::Conflict
                )
            )
            && let Some(line) = merge_line(task, lead_busy)
        {
            return line;
        }
        return baton_i18n::text(LIMIT_FAILED_LABEL).to_owned();
    }
    if task.status == TaskStatus::Failed
        && let Some(err) = task.error.as_deref().filter(|s| !s.is_empty())
    {
        return err.to_owned();
    }
    merge_line(task, lead_busy)
        .unwrap_or_else(|| if task.writes { t!("Edits files") } else { t!("Read-only") }.to_owned())
}

fn stalled_minutes(stalled_since: u64, now: u64) -> u64 {
    (now.saturating_sub(stalled_since) / 60_000).max(1)
}

/// Warning for a running task that stopped responding.
pub fn stalled_line(task: &TaskInfo, now: u64) -> Option<String> {
    if task.status != TaskStatus::Running {
        return None;
    }
    let since = task.stalled_since?;
    Some(t!("Seems stuck · no response for {mins} min", mins = stalled_minutes(since, now)))
}

fn translated_progress_warning(w: &str) -> String {
    if let Some(rest) = w.strip_prefix("over its token budget (") {
        let used_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let used = &rest[..used_end];
        if !used.is_empty()
            && let Some(after_of) = rest[used_end..].strip_prefix(" of ")
        {
            let run_end = after_of.find(char::is_whitespace).unwrap_or(after_of.len());
            let run = &after_of[..run_end];
            if let Some(close) = run.rfind(')')
                && close > 0
            {
                return t!("Over the token budget ({used} / {budget})", used, budget = &run[..close]);
            }
        }
    }
    if let Some(rest) = w.strip_prefix("no file changes after ") {
        let digits_end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
        if digits_end > 0
            && let Some(after_min) = rest[digits_end..].strip_prefix(" min")
        {
            let mins = &rest[..digits_end];
            if let Some(after_and) = after_min.strip_prefix(" and ") {
                let tok_end = after_and.find(char::is_whitespace).unwrap_or(after_and.len());
                let tok = &after_and[..tok_end];
                if !tok.is_empty() && after_and[tok_end..].starts_with(" tokens read") {
                    return t!("No files changed for {mins} min, {tok} tokens used", mins, tok);
                }
            }
            return t!("No files changed for {mins} min", mins);
        }
    }
    w.to_owned()
}

/// Warning for a running task that burns tokens without progress or is over budget.
pub fn progress_warning_line(task: &TaskInfo) -> Option<String> {
    if task.status != TaskStatus::Running {
        return None;
    }
    let warning = task.progress_warning.as_deref().filter(|s| !s.is_empty())?;
    Some(t!("Needs attention · {warning}", warning = translated_progress_warning(warning)))
}

fn format_tokens(v: u64) -> String {
    if v < 1_000 {
        return v.to_string();
    }
    if v < 999_500 {
        if v < 9_950 {
            let tenths = (v + 50) / 100;
            return if tenths.is_multiple_of(10) {
                format!("{}k", tenths / 10)
            } else {
                format!("{}.{}k", tenths / 10, tenths % 10)
            };
        }
        return format!("{}k", (v + 500) / 1_000);
    }
    if v < 9_950_000 {
        let tenths = (v + 50_000) / 100_000;
        return if tenths.is_multiple_of(10) {
            format!("{}M", tenths / 10)
        } else {
            format!("{}.{}M", tenths / 10, tenths % 10)
        };
    }
    format!("{}M", v.saturating_add(500_000) / 1_000_000)
}

fn format_grouped(n: u64) -> String {
    let digits = n.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Compact token line, and the exact numbers for its tooltip.
pub fn task_usage_line(usage: &TaskUsage) -> (String, String) {
    let written = usage.cached_write_tokens;
    let read = usage
        .input_tokens
        .saturating_add(usage.cached_read_tokens)
        .saturating_add(written);
    let share = if read > 0 && usage.cached_read_tokens > 0 {
        let pct = ((usage.cached_read_tokens as f64 / read as f64) * 100.0).round() as u64;
        t!(" ({pct}% cached)", pct)
    } else {
        String::new()
    };
    let mut parts = vec![t!("Newly read {count}", count = format_grouped(usage.input_tokens))];
    if usage.cached_read_tokens > 0 {
        parts.push(t!("Read from cache {count}", count = format_grouped(usage.cached_read_tokens)));
    }
    if written > 0 {
        parts.push(t!("Written to cache {count}", count = format_grouped(written)));
    }
    parts.push(t!("Output {count}", count = format_grouped(usage.output_tokens)));
    (
        t!("Tokens in {read}{share} · out {out}", read = format_tokens(read), share, out = format_tokens(usage.output_tokens)),
        parts.join(" · "),
    )
}

/// Member names by id, preferring the lead's own team.
pub fn member_names(teams: &[Team], tasks: &[TaskInfo], team_id: Option<&str>) -> BTreeMap<String, String> {
    let mut names = BTreeMap::new();
    for team in teams {
        for m in &team.members {
            names.insert(m.id.clone(), m.name.clone());
        }
    }
    let preferred = if let Some(tid) = team_id.filter(|id| !id.is_empty()) {
        teams.iter().find(|t| t.id == tid)
    } else if !tasks.is_empty() {
        teams.iter().find(|team| {
            tasks
                .iter()
                .any(|task| team.members.iter().any(|m| m.id == task.member_id && m.name == task.member_name))
        })
    } else {
        None
    };
    if let Some(team) = preferred {
        for m in &team.members {
            names.insert(m.id.clone(), m.name.clone());
        }
    }
    for task in tasks {
        if !task.member_id.is_empty() && !task.member_name.is_empty() {
            names.insert(task.member_id.clone(), task.member_name.clone());
        }
    }
    names
}

fn strip_trailing_paren(raw: &str) -> &str {
    let s = raw.trim_end();
    if let Some(inner) = s.strip_suffix(')')
        && let Some(open) = inner.rfind('(')
        && !inner[open + 1..].contains(')')
    {
        return inner[..open].trim();
    }
    raw.trim()
}

/// "Reassigned A → B at usage limit".
pub fn reassigned_line(reassigned: &[String], names: &BTreeMap<String, String>) -> Option<String> {
    if reassigned.is_empty() {
        return None;
    }
    let mut pairs = Vec::with_capacity(reassigned.len());
    for raw in reassigned {
        let cleaned = strip_trailing_paren(raw);
        let mut split = cleaned.split('→').map(str::trim);
        let (Some(from), Some(to), None) = (split.next(), split.next(), split.next()) else {
            return Some(t!("Reassigned at usage limit ({list})", list = reassigned.join(", ")));
        };
        if from.is_empty() || to.is_empty() {
            return Some(t!("Reassigned at usage limit ({list})", list = reassigned.join(", ")));
        }
        pairs.push((from, to));
    }
    let mut chains: Vec<Vec<&str>> = Vec::new();
    for (from, to) in pairs {
        if let Some(last) = chains.last_mut()
            && last.last() == Some(&from)
        {
            last.push(to);
        } else {
            chains.push(vec![from, to]);
        }
    }
    let path = chains
        .into_iter()
        .map(|chain| {
            chain
                .into_iter()
                .map(|id| names.get(id).map_or(id, String::as_str))
                .collect::<Vec<_>>()
                .join(" → ")
        })
        .collect::<Vec<_>>()
        .join(", ");
    Some(t!("Reassigned {path} at usage limit", path))
}

/// Colour of a task conversation in the rail. `busy`: its agent is working.
pub fn task_tone(task: Option<&TaskInfo>, busy: bool, waiting: bool) -> TaskTone {
    if waiting {
        return TaskTone::Wait;
    }
    if busy || task.is_some_and(|t| matches!(t.status, TaskStatus::Running | TaskStatus::Starting)) {
        return TaskTone::Run;
    }
    let Some(task) = task else {
        return TaskTone::Idle;
    };
    if task.status == TaskStatus::Done {
        return TaskTone::Done;
    }
    if is_limit_failed(task) {
        return TaskTone::Warn;
    }
    if task.status == TaskStatus::Failed {
        return TaskTone::Fail;
    }
    TaskTone::Idle
}

/// "Update README · Running · Reassigned A → B at usage limit".
pub fn task_label(title: &str, task: Option<&TaskInfo>, waiting: bool, names: &BTreeMap<String, String>) -> String {
    let mut parts = vec![title.to_owned()];
    if waiting {
        parts.push(t!("Waiting for reply").to_owned());
    } else if let Some(task) = task {
        if is_limit_failed(task) {
            parts.push(baton_i18n::text(LIMIT_FAILED_LABEL).to_owned());
            if task.isolated && task.merge_state == Some(MergeState::Discarded) {
                parts.push(
                    if task.changes.is_empty() {
                        baton_i18n::text(DISCARDED_EMPTY_LABEL)
                    } else {
                        baton_i18n::text(DISCARDED_CHANGES_LABEL)
                    }
                    .to_owned(),
                );
            }
        } else if task.merge_state == Some(MergeState::Pending) && !task.status.is_active() {
            parts.push(t!("Waiting to merge").to_owned());
        } else if task.isolated && task.merge_state == Some(MergeState::Discarded) && !task.status.is_active() {
            parts.push(
                if task.changes.is_empty() {
                    baton_i18n::text(DISCARDED_EMPTY_LABEL)
                } else {
                    baton_i18n::text(DISCARDED_CHANGES_LABEL)
                }
                .to_owned(),
            );
        } else {
            parts.push(status_badge(task.status).0.to_owned());
        }
    }
    if let Some(task) = task
        && !task.reassigned.is_empty()
        && let Some(note) = reassigned_line(&task.reassigned, names)
    {
        parts.push(note);
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::team::TeamMember;

    fn make_task() -> TaskInfo {
        TaskInfo {
            id: "t1".to_owned(),
            lead_agent_id: "claude".to_owned(),
            lead_session_id: "lead".to_owned(),
            title: "로그인 버그 수정".to_owned(),
            member_id: "antigravity-claude-opus-5-5".to_owned(),
            member_name: "Antigravity · Opus".to_owned(),
            agent_id: "antigravity".to_owned(),
            session_id: Some("sub-1".to_owned()),
            status: TaskStatus::Done,
            writes: true,
            started_at: Some(100),
            ended_at: Some(200),
            isolated: true,
            ..TaskInfo::default()
        }
    }

    fn sample_teams() -> Vec<Team> {
        let member = |id: &str, name: &str, agent: &str| TeamMember {
            id: id.to_owned(),
            name: name.to_owned(),
            agent_id: agent.to_owned(),
            profile_id: "default".to_owned(),
            ..TeamMember::default()
        };
        vec![Team {
            id: "auto".to_owned(),
            name: "자동".to_owned(),
            max_parallel: 3,
            isolation: "worktree".to_owned(),
            rules: String::new(),
            members: vec![
                member("claude-opus-5-5", "Claude · Opus", "claude"),
                member("antigravity-claude-opus-5-5", "Antigravity · Opus", "antigravity"),
                member("codex-deep", "Codex · 깊게", "codex"),
            ],
            ..Team::default()
        }]
    }

    #[test]
    fn merge_lines_partial_merges_and_review() {
        let partial = TaskInfo {
            merge_state: Some(MergeState::Pending),
            merged: vec!["src/a.ts".to_owned(), "src/b.ts".to_owned()],
            changes: vec!["M src/c.ts".to_owned(), "A src/d.ts".to_owned(), "D e.ts".to_owned()],
            ..make_task()
        };

        assert_eq!(merge_line(&TaskInfo { merge_state: Some(MergeState::Discarded), ..make_task() }, false).as_deref(), Some("Cleared with no changes"));
        assert_eq!(merge_line(&TaskInfo { merge_state: Some(MergeState::Discarded), changes: vec!["M src/a.ts".to_owned()], ..make_task() }, false).as_deref(), Some("Changes discarded"));
        assert_eq!(merge_line(&TaskInfo { isolated: false, merge_state: Some(MergeState::Discarded), ..make_task() }, false), None);
        assert_eq!(merge_line(&TaskInfo { merge_state: Some(MergeState::Pending), changes: vec!["M a.ts".to_owned(), "M b.ts".to_owned()], ..make_task() }, false).as_deref(), Some("2 files changed · Waiting to merge"));
        assert_eq!(merge_line(&TaskInfo { merge_state: Some(MergeState::Pending), changes: vec!["M a.ts".to_owned()], ..make_task() }, true).as_deref(), Some("1 file changed · Reviewing merge"));
        assert_eq!(merge_line(&TaskInfo { merge_state: Some(MergeState::Merged), ..make_task() }, false).as_deref(), Some("Merged into the workspace"));
        assert_eq!(merge_line(&TaskInfo { merge_state: Some(MergeState::None), ..make_task() }, false).as_deref(), Some("No files changed"));
        assert_eq!(merge_line(&TaskInfo { merge_state: Some(MergeState::Conflict), conflicts: vec!["src/a.ts".to_owned()], ..make_task() }, false).as_deref(), Some("1 conflict · resolve it in the workspace"));

        assert_eq!(merge_progress(&TaskInfo { merge_state: Some(MergeState::Pending), changes: vec!["M a.ts".to_owned()], ..make_task() }), None);
        assert_eq!(merge_progress(&partial).as_deref(), Some("2 merged · 3 left"));
        assert_eq!(merge_progress(&TaskInfo { merge_state: Some(MergeState::Merged), changes: Vec::new(), ..partial.clone() }).as_deref(), Some("2 merged"));
        assert_eq!(merge_line(&partial, false).as_deref(), Some("2 merged · 3 left · Waiting to merge"));
        assert_eq!(merge_line(&partial, true).as_deref(), Some("2 merged · 3 left · Reviewing merge"));
        assert_eq!(merge_line(&TaskInfo { merge_state: Some(MergeState::Conflict), conflicts: vec!["src/b.ts".to_owned()], ..partial.clone() }, false).as_deref(), Some("1 conflict · 2 merged · 3 left"));
        assert_eq!(merge_line(&TaskInfo { merge_state: Some(MergeState::Conflict), conflicts: vec!["src/b.ts".to_owned()], changes: Vec::new(), ..partial.clone() }, false).as_deref(), Some("1 conflict · resolve it in the workspace"));
        assert_eq!(merge_line(&TaskInfo { merge_state: Some(MergeState::Merged), changes: Vec::new(), ..partial.clone() }, false).as_deref(), Some("Merged into the workspace"));
        assert_eq!(merge_line(&TaskInfo { merge_state: Some(MergeState::Discarded), ..partial.clone() }, false).as_deref(), Some("2 merged · the rest discarded"));

        assert!(TaskInfo { merge_state: Some(MergeState::Pending), changes: vec!["M a.ts".to_owned()], ..make_task() }.can_review());
        assert!(partial.can_review());
        assert!(TaskInfo { merge_state: Some(MergeState::Conflict), conflicts: vec!["src/b.ts".to_owned()], ..partial.clone() }.can_review());
        assert!(!TaskInfo { merge_state: Some(MergeState::Conflict), conflicts: vec!["a.ts".to_owned()], changes: vec!["M a.ts".to_owned()], ..make_task() }.can_review());
        assert!(!TaskInfo { merge_state: Some(MergeState::Pending), changes: Vec::new(), ..make_task() }.can_review());
        assert!(!TaskInfo { isolated: false, merge_state: Some(MergeState::Pending), changes: vec!["M a.ts".to_owned()], ..make_task() }.can_review());
        assert!(!TaskInfo { merge_state: Some(MergeState::Discarded), ..partial.clone() }.can_review());
        assert!(!TaskInfo { merge_state: Some(MergeState::Merged), ..partial }.can_review());
    }

    #[test]
    fn member_names_and_reassigned_line() {
        let teams = sample_teams();
        let names = member_names(&teams, &[], Some("auto"));
        assert_eq!(
            reassigned_line(&["claude-opus-5-5 → antigravity-claude-opus-5-5 (usage limit)".to_owned()], &names).as_deref(),
            Some("Reassigned Claude · Opus → Antigravity · Opus at usage limit"),
        );
        assert_eq!(
            reassigned_line(
                &[
                    "claude-opus-5-5 → antigravity-claude-opus-5-5 (usage limit)".to_owned(),
                    "antigravity-claude-opus-5-5 → codex-deep (usage limit)".to_owned(),
                ],
                &names,
            )
            .as_deref(),
            Some("Reassigned Claude · Opus → Antigravity · Opus → Codex · 깊게 at usage limit"),
        );
        let fallback_names = member_names(&[], &[make_task()], None);
        assert_eq!(
            reassigned_line(&["claude-opus-5-5 → antigravity-claude-opus-5-5 (usage limit)".to_owned()], &fallback_names).as_deref(),
            Some("Reassigned claude-opus-5-5 → Antigravity · Opus at usage limit"),
        );
        assert_eq!(
            reassigned_line(&["unknown-a → unknown-b (usage limit)".to_owned()], &BTreeMap::new()).as_deref(),
            Some("Reassigned unknown-a → unknown-b at usage limit"),
        );
        assert_eq!(reassigned_line(&[], &names), None);
    }

    #[test]
    fn badges_sub_lines_tones_and_labels() {
        let teams = sample_teams();
        let names = member_names(&teams, &[], Some("auto"));

        let limit_failed = TaskInfo {
            status: TaskStatus::Failed,
            limit_hit: true,
            error: Some("member 'claude-opus-5-5' hit its usage limit (resets 12:00 UTC)".to_owned()),
            ..make_task()
        };
        assert_eq!(task_badge(&limit_failed, false), ("Stopped by usage limit", TaskTone::Warn));
        assert_eq!(task_sub_line(&limit_failed, false), "Stopped by usage limit");
        assert_eq!(task_tone(Some(&limit_failed), false, false), TaskTone::Warn);
        assert_eq!(task_label("README 갱신", Some(&limit_failed), false, &names), "README 갱신 · Stopped by usage limit");

        let limit_discarded = TaskInfo { merge_state: Some(MergeState::Discarded), ..limit_failed.clone() };
        assert_eq!(task_sub_line(&limit_discarded, false), "Cleared with no changes");
        assert_eq!(task_label("README 갱신", Some(&limit_discarded), false, &names), "README 갱신 · Stopped by usage limit · Cleared with no changes");

        let generic_fail = TaskInfo {
            status: TaskStatus::Failed,
            error: Some("connection refused".to_owned()),
            ..make_task()
        };
        assert_eq!(task_badge(&generic_fail, false), ("Failed", TaskTone::Fail));
        assert_eq!(task_sub_line(&generic_fail, false), "connection refused");
        assert_eq!(task_tone(Some(&generic_fail), false, false), TaskTone::Fail);
        assert_eq!(task_label("README 갱신", Some(&generic_fail), false, &names), "README 갱신 · Failed");

        let reassigned_fail = TaskInfo {
            status: TaskStatus::Failed,
            limit_hit: true,
            reassigned: vec!["claude-opus-5-5 → antigravity-claude-opus-5-5 (usage limit)".to_owned()],
            error: Some("connection refused".to_owned()),
            ..make_task()
        };
        assert_eq!(task_badge(&reassigned_fail, false), ("Failed", TaskTone::Fail));
        assert_eq!(task_badge(&reassigned_fail, true), ("Needs permission", TaskTone::Wait));

        let reassigned_done = TaskInfo {
            limit_hit: true,
            reassigned: vec!["claude-opus-5-5 → antigravity-claude-opus-5-5 (usage limit)".to_owned()],
            ..make_task()
        };
        assert_eq!(task_tone(Some(&reassigned_done), false, false), TaskTone::Done);
        assert_eq!(
            task_label("README 갱신", Some(&reassigned_done), false, &names),
            "README 갱신 · Done · Reassigned Claude · Opus → Antigravity · Opus at usage limit",
        );

        let discarded_empty = TaskInfo { merge_state: Some(MergeState::Discarded), ..make_task() };
        assert_eq!(task_label("README 갱신", Some(&discarded_empty), false, &names), "README 갱신 · Cleared with no changes");
        let discarded_changed = TaskInfo { merge_state: Some(MergeState::Discarded), changes: vec!["M README.md".to_owned()], ..make_task() };
        assert_eq!(task_label("README 갱신", Some(&discarded_changed), false, &names), "README 갱신 · Changes discarded");
        assert_eq!(task_label("README 갱신", Some(&make_task()), true, &names), "README 갱신 · Waiting for reply");
        assert_eq!(task_sub_line(&TaskInfo { status: TaskStatus::WaitingLock, ..make_task() }, false), "Waiting for another task that is editing files");
    }

    #[test]
    fn formats_tokens_and_task_usage() {
        for (n, expected) in [
            (0, "0"),
            (42, "42"),
            (999, "999"),
            (1_000, "1k"),
            (1_200, "1.2k"),
            (8_000, "8k"),
            (9_949, "9.9k"),
            (9_950, "10k"),
            (120_000, "120k"),
            (999_500, "1M"),
            (1_300_000, "1.3M"),
            (12_000_000, "12M"),
        ] {
            assert_eq!(format_tokens(n), expected, "{n}");
        }
        assert_eq!(
            task_usage_line(&TaskUsage { input_tokens: 120_345, output_tokens: 8_120, cached_read_tokens: 0, cached_write_tokens: 0 }),
            ("Tokens in 120k · out 8.1k".to_owned(), "Newly read 120,345 · Output 8,120".to_owned()),
        );
        assert_eq!(
            task_usage_line(&TaskUsage { input_tokens: 18, output_tokens: 18_000, cached_read_tokens: 345_000, cached_write_tokens: 20_000 }),
            (
                "Tokens in 365k (95% cached) · out 18k".to_owned(),
                "Newly read 18 · Read from cache 345,000 · Written to cache 20,000 · Output 18,000".to_owned(),
            ),
        );
    }

    #[test]
    fn stalled_and_progress_warning_lines() {
        let running = TaskInfo { status: TaskStatus::Running, stalled_since: Some(1_000), ..make_task() };
        assert_eq!(stalled_line(&running, 1_000 + 5 * 60_000 + 20_000).as_deref(), Some("Seems stuck · no response for 5 min"));
        assert_eq!(stalled_line(&running, 1_500).as_deref(), Some("Seems stuck · no response for 1 min"));
        assert_eq!(stalled_line(&TaskInfo { stalled_since: None, ..running.clone() }, 1_000_000_000), None);
        assert_eq!(stalled_line(&TaskInfo { status: TaskStatus::Done, stalled_since: Some(1), ..make_task() }, 1_000_000_000), None);

        assert_eq!(
            progress_warning_line(&TaskInfo { status: TaskStatus::Running, progress_warning: Some("over its token budget (2M of 1M)".to_owned()), ..make_task() }).as_deref(),
            Some("Needs attention · Over the token budget (2M / 1M)"),
        );
        assert_eq!(
            progress_warning_line(&TaskInfo { status: TaskStatus::Running, progress_warning: Some("no file changes after 6 min and 1.2M tokens read; consider cancelling".to_owned()), ..make_task() }).as_deref(),
            Some("Needs attention · No files changed for 6 min, 1.2M tokens used"),
        );
        assert_eq!(
            progress_warning_line(&TaskInfo { status: TaskStatus::Running, progress_warning: Some("no file changes after 8 min; consider".to_owned()), ..make_task() }).as_deref(),
            Some("Needs attention · No files changed for 8 min"),
        );
        assert_eq!(progress_warning_line(&TaskInfo { status: TaskStatus::Running, progress_warning: None, ..make_task() }), None);
        assert_eq!(progress_warning_line(&TaskInfo { status: TaskStatus::Done, progress_warning: Some("x".to_owned()), ..make_task() }), None);
    }
}
