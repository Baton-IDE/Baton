//! Desktop notifications when Baton's window isn't active.
//!
//! Pure text/settings helpers mirror `src/notify.ts` and `titleOf` in `src/App.tsx`;
//! [`Notifier`] listens to [`StoreNotice`] events from [`Store`], coalesces bursts over
//! [`COALESCE_DELAY`], delivers via GPUI's `SystemNotification`, and routes clicks back
//! to the conversation.

use std::time::Duration;

use baton_model::{AppState, PermissionRequest, TaskInfo, TaskStatus};
use gpui::{App, AppContext as _, Context, Entity, Global, Subscription, SystemNotification, Task, WeakEntity};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    notices::{self, NewNotice, Target},
    prefs::Prefs,
    shell_frame::Frame,
    store::{Store, StoreNotice},
};

pub const PREF_KEY: &str = "notifications";
pub const COALESCE_DELAY: Duration = Duration::from_millis(1500);
pub const LEAD_LIMIT_NOTICE: &str = mark!("The lead hit its usage limit · you can hand over to another agent");

/// Titles that only stand for "not named yet". The Korean ones are in chats saved by older versions.
const PLACEHOLDER_TITLES: &[&str] = &["", "New chat", "Chat", "새 대화", "대화"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeKind {
    Turn,
    Permission,
    Task,
    Limit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifySettings {
    pub enabled: bool,
    pub turn: bool,
    pub permission: bool,
    pub task: bool,
    pub limit: bool,
}

impl Default for NotifySettings {
    fn default() -> Self {
        Self { enabled: true, turn: true, permission: true, task: true, limit: true }
    }
}

impl NotifySettings {
    pub fn allows(self, kind: NoticeKind) -> bool {
        self.enabled
            && match kind {
                NoticeKind::Turn => self.turn,
                NoticeKind::Permission => self.permission,
                NoticeKind::Task => self.task,
                NoticeKind::Limit => self.limit,
            }
    }

    pub fn load(cx: &App) -> Self {
        parse_settings(&Prefs::get(PREF_KEY, cx))
    }

    pub fn save(self, cx: &mut App) {
        let value = serde_json::to_value(self).unwrap_or(Value::Null);
        Prefs::set(PREF_KEY, value, cx);
    }
}

/// Anything missing or malformed falls back to the default (on).
pub fn parse_settings(raw: &Value) -> NotifySettings {
    let map = raw.as_object();
    let pick = |key: &str| map.and_then(|m| m.get(key)).and_then(Value::as_bool).unwrap_or(true);
    NotifySettings {
        enabled: pick("enabled"),
        turn: pick("turn"),
        permission: pick("permission"),
        task: pick("task"),
        limit: pick("limit"),
    }
}

// ---- pure text helpers ----

/// Collapses whitespace and truncates to `max` characters with a trailing ellipsis.
pub fn truncate(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    let mut out: String = flat.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// The conversation's title, or the agent's name while it has no real title yet.
pub fn notice_title(session_title: Option<&str>, agent_name: Option<&str>) -> String {
    let title = session_title.map(str::trim).unwrap_or("");
    if !PLACEHOLDER_TITLES.contains(&title) && title != t!("New chat") && title != t!("Chat") {
        return title.to_owned();
    }
    let agent = agent_name.map(str::trim).unwrap_or("");
    if !agent.is_empty() { agent.to_owned() } else { "Baton".to_owned() }
}

/// A notification's title for a conversation: its title, or its agent's name.
pub fn title_of(state: &AppState, key: &str, agent_id: &str) -> String {
    let session_title = state.session(key).map(|s| s.title.as_str());
    let agent_name = state.agents.iter().find(|a| a.id == agent_id).map(|a| a.name.as_str()).unwrap_or(agent_id);
    notice_title(session_title, Some(agent_name))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TurnOutcome {
    StopReason(String),
    Error(String),
}

/// What to say when a turn ends, or `None` for nothing. A turn the user stopped
/// themselves isn't news to them.
pub fn turn_notice(outcome: &TurnOutcome, user_cancelled: bool) -> Option<String> {
    match outcome {
        TurnOutcome::Error(err) => {
            let text = if err.is_empty() { t!("Something went wrong") } else { err.as_str() };
            Some(truncate(text, 120))
        }
        TurnOutcome::StopReason(reason) => match reason.as_str() {
            "end_turn" => Some(t!("Response finished").to_owned()),
            "cancelled" => (!user_cancelled).then(|| t!("Response interrupted").to_owned()),
            "refusal" => Some(t!("The agent refused the request").to_owned()),
            other => Some(t!("Response stopped · {other}", other)),
        },
    }
}

pub fn permission_notice(request: &PermissionRequest) -> String {
    let tool = request.tool_call.as_ref().and_then(|t| t.title.as_deref()).map(str::trim).unwrap_or("");
    if tool.is_empty() {
        t!("Permission needed").to_owned()
    } else {
        t!("Permission needed: {tool}", tool = truncate(tool, 80))
    }
}

pub fn question_notice(question: &str) -> String {
    let summary = truncate(question, 80);
    if summary.is_empty() {
        t!("The agent has a question").to_owned()
    } else {
        t!("The agent has a question: {summary}", summary)
    }
}

fn is_ended(status: TaskStatus) -> bool {
    matches!(status, TaskStatus::Done | TaskStatus::Failed)
}

/// Fires once, when a task moves into done or failed.
pub fn task_transition_notice(prev: Option<&TaskInfo>, next: &TaskInfo) -> Option<String> {
    if !is_ended(next.status) || prev.map(|p| p.status) == Some(next.status) {
        return None;
    }
    let (member, title) = (&next.member_name, &next.title);
    Some(if next.status == TaskStatus::Done {
        t!("{member} · {title} finished", member, title)
    } else {
        t!("{member} · {title} failed", member, title)
    })
}

/// Fires once, when a running task becomes stalled (silent for minutes).
pub fn task_stalled_notice(prev: Option<&TaskInfo>, next: &TaskInfo) -> Option<String> {
    if next.status != TaskStatus::Running || next.stalled_since.is_none() || prev.is_some_and(|p| p.stalled_since.is_some()) {
        return None;
    }
    Some(t!("{member} · {title}: not responding", member = next.member_name, title = next.title))
}

/// Fires when a usage limit moved the task to another member.
pub fn reassign_notice(prev: Option<&TaskInfo>, next: &TaskInfo) -> Option<String> {
    let before = prev.map_or(0, |p| p.reassigned.len());
    if next.reassigned.len() <= before {
        return None;
    }
    Some(t!("{title}: handed over to {member} because of a usage limit", title = next.title, member = next.member_name))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub kind: NoticeKind,
    pub key: String,
    pub title: String,
    pub body: String,
}

/// Several notices at once become one: the first title/key plus a count, and the first few lines.
pub fn summarize(notices: &[Notice]) -> Option<Notice> {
    let first = notices.first()?;
    if notices.len() == 1 {
        return Some(first.clone());
    }
    let mut lines: Vec<&str> = notices.iter().take(3).map(|n| n.body.as_str()).collect();
    if notices.len() > 3 {
        lines.push("…");
    }
    Some(Notice {
        kind: first.kind,
        key: first.key.clone(),
        title: tn!(notices.len() - 1, "{title} and {n} more", "{title} and {n} more", title = first.title),
        body: lines.join("\n"),
    })
}

// ---- desktop notifier ----

/// Keeps the installed [`Notifier`] alive for the app's lifetime.
struct InstalledNotifier(#[allow(dead_code)] Entity<Notifier>);

impl Global for InstalledNotifier {}

pub struct Notifier {
    frame: WeakEntity<Frame>,
    pending: Vec<Notice>,
    timer: Option<Task<()>>,
    _subscription: Subscription,
}

impl Notifier {
    fn new(frame: &Entity<Frame>, store: &Entity<Store>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.subscribe(store, |this, store, notice: &StoreNotice, cx| {
            this.on_notice(store, notice, cx);
        });
        Self { frame: frame.downgrade(), pending: Vec::new(), timer: None, _subscription: subscription }
    }

    fn chat_visible_in_active_window(&self, store: &Entity<Store>, key: &str, cx: &App) -> bool {
        let Some(active) = cx.active_window() else { return false };
        let frame = if cx.has_global::<crate::windows::Windows>() {
            crate::windows::frame_for_handle(active, cx)
        } else {
            self.frame.upgrade()
        };
        let Some(frame) = frame else { return false };
        let store = store.read(cx);
        let target = store.current_key(key);
        frame.read(cx).visible_chats().iter().any(|shown| store.current_key(shown) == target)
    }

    fn on_notice(&mut self, store: Entity<Store>, notice: &StoreNotice, cx: &mut Context<Self>) {
        if notice.body.is_empty() {
            return;
        }
        let title = title_of(&store.read(cx).state, &notice.key, &notice.agent_id);
        if !self.chat_visible_in_active_window(&store, &notice.key, cx) {
            let mut entry = NewNotice::new(notice.tone, notice.body.clone())
                .title(title.clone())
                .target(Target::Chat(notice.key.clone()));
            if let Some(key) = &notice.notice_key {
                entry = entry.key(key.clone());
            }
            notices::post(entry, cx);
        }
        if cx.active_window().is_some() || !NotifySettings::load(cx).allows(notice.kind) {
            return;
        }
        self.pending.push(Notice {
            kind: notice.kind,
            key: notice.key.clone(),
            title,
            body: notice.body.clone(),
        });
        if self.timer.is_none() {
            let timer = cx.background_executor().timer(COALESCE_DELAY);
            let task = cx.spawn(async move |this, cx| {
                timer.await;
                let _ = this.update(cx, |this, cx| this.flush(cx));
            });
            self.timer = Some(task);
        }
    }

    fn flush(&mut self, cx: &mut Context<Self>) {
        // Detach instead of dropping the task that is currently executing this flush.
        if let Some(task) = self.timer.take() {
            task.detach();
        }
        let batch = std::mem::take(&mut self.pending);
        // Re-check focus at delivery: returning during the wait makes it moot.
        if cx.active_window().is_some() {
            return;
        }
        if let Some(summary) = summarize(&batch) {
            cx.show_system_notification(SystemNotification {
                tag: summary.key.into(),
                title: summary.title.into(),
                body: summary.body.into(),
                actions: Vec::new(),
            });
        }
    }
}

/// Starts listening to [`StoreNotice`] events and routes notification clicks to the window
/// showing the chat's folder, or else the current one.
pub fn install(frame: &Entity<Frame>, cx: &mut App) {
    let store = frame.read(cx).store.clone();
    let notifier = cx.new(|cx| Notifier::new(frame, &store, cx));
    let weak_store = store.downgrade();
    let weak_frame = frame.downgrade();
    cx.on_system_notification_response(move |response, cx| {
        cx.activate(true);
        let Some(store) = weak_store.upgrade() else { return };
        let (key, target_window) = {
            let store = store.read(cx);
            let key = store.current_key(&response.tag).to_owned();
            let exists = store.state.session(&key).is_some();
            let target = exists.then(|| store.state.window_of_chat(&key));
            (exists.then_some(key), target)
        };
        let resolved = target_window
            .and_then(|id| crate::windows::frame_and_handle(id, cx))
            .or_else(|| crate::windows::current(cx).map(|(handle, frame, _)| (handle, frame)))
            .or_else(|| Some((cx.windows().into_iter().next(), weak_frame.upgrade()?)));
        if let Some((handle, frame)) = resolved {
            if let Some(handle) = handle {
                let _ = handle.update(cx, |_, window, _| window.activate_window());
            }
            if let Some(key) = key {
                frame.update(cx, |frame, cx| frame.open(&key, cx));
            }
        }
    });
    cx.set_global(InstalledNotifier(notifier));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        shell_saved::Saved,
        store::tests::{end_turn, fake, finish, hub_error, new_chat, open, opened, put, send},
    };
    use baton_model::{Action, AgentInfo, ElicitationRequest, ElicitationSchema, PermissionToolCall};
    use gpui::{Empty, SystemNotificationResponse, TestAppContext};
    use serde_json::{Map, json};
    use std::rc::Rc;

    fn task() -> TaskInfo {
        TaskInfo {
            id: "t1".into(),
            lead_agent_id: "claude".into(),
            lead_session_id: "s1".into(),
            title: "로그인 화면 고치기".into(),
            member_id: "m1".into(),
            member_name: "코덱스".into(),
            agent_id: "codex".into(),
            session_id: Some("s2".into()),
            status: TaskStatus::Running,
            writes: true,
            started_at: Some(1),
            ..TaskInfo::default()
        }
    }

    fn task_json(over: Value) -> Value {
        let mut base = json!({
            "id": "t1",
            "leadAgentId": "claude",
            "leadSessionId": "s1",
            "title": "로그인 화면 고치기",
            "memberId": "m1",
            "memberName": "코덱스",
            "agentId": "codex",
            "sessionId": "s2",
            "status": "running",
            "writes": true,
            "startedAt": 1,
            "endedAt": null,
            "error": null,
            "isolated": false,
            "changes": [],
            "mergeState": null,
            "conflicts": [],
            "merged": [],
            "reassigned": [],
            "limitHit": false
        });
        base.as_object_mut().unwrap().extend(over.as_object().unwrap().clone());
        base
    }

    struct Harness {
        api: Rc<crate::store::tests::FakeApi>,
        store: Entity<Store>,
        frame: Entity<Frame>,
    }

    fn setup(cx: &mut TestAppContext, prepare: impl FnOnce(&crate::store::tests::FakeApi)) -> (Harness, &mut gpui::VisualTestContext) {
        let api = fake();
        prepare(&api);
        let store = open(&api, None, cx);
        let frame = cx.new(|cx| Frame::new(store.clone(), Saved::default(), None, cx));
        let (_, cx) = cx.add_window_view(|_, _| Empty);
        cx.update(|_, cx| {
            cx.set_app_identity(crate::edition::APP_ID, crate::edition::APP_NAME);
            install(&frame, cx);
        });
        cx.deactivate_window();
        cx.run_until_parked();
        (Harness { api, store, frame }, cx)
    }

    fn deliver(store: &Entity<Store>, name: &str, payload: Value, cx: &mut gpui::VisualTestContext) {
        store.update(cx, |store, cx| store.receive(vec![(name.into(), payload)], cx));
    }

    fn wait_batch(cx: &mut gpui::VisualTestContext) {
        cx.executor().advance_clock(COALESCE_DELAY);
        cx.run_until_parked();
    }

    fn set_settings(settings: NotifySettings, cx: &mut gpui::VisualTestContext) {
        cx.update(|_, cx| settings.save(cx));
    }

    // ---- ported pure text tests ----

    #[test]
    fn turn_notice_cases() {
        assert_eq!(turn_notice(&TurnOutcome::StopReason("end_turn".into()), false).as_deref(), Some("Response finished"));
        assert_eq!(turn_notice(&TurnOutcome::StopReason("cancelled".into()), true), None);
        assert_eq!(turn_notice(&TurnOutcome::StopReason("cancelled".into()), false).as_deref(), Some("Response interrupted"));
        assert_eq!(
            turn_notice(&TurnOutcome::StopReason("refusal".into()), false).as_deref(),
            Some("The agent refused the request")
        );
        assert_eq!(
            turn_notice(&TurnOutcome::StopReason("max_tokens".into()), false).as_deref(),
            Some("Response stopped · max_tokens")
        );
        assert_eq!(turn_notice(&TurnOutcome::Error("연결이 끊겼어요".into()), false).as_deref(), Some("연결이 끊겼어요"));
        assert_eq!(turn_notice(&TurnOutcome::Error(String::new()), false).as_deref(), Some("Something went wrong"));
        let long = turn_notice(&TurnOutcome::Error("가".repeat(300)), false).unwrap();
        assert_eq!(long.chars().count(), 120);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn truncate_flattens_whitespace_and_keeps_short_text() {
        assert_eq!(truncate("a\n  b\tc", 120), "a b c");
        assert_eq!(truncate("abcdef", 4), "abc…");
    }

    #[test]
    fn notice_title_prefers_real_title_then_agent() {
        assert_eq!(notice_title(Some("버그 수정"), Some("Claude")), "버그 수정");
        assert_eq!(notice_title(Some("새 대화"), Some("Claude")), "Claude");
        assert_eq!(notice_title(Some("대화"), Some("Claude")), "Claude");
        assert_eq!(notice_title(None, None), "Baton");
    }

    #[test]
    fn title_of_looks_up_session_and_agent() {
        let mut state = AppState::new();
        state.agents.push(serde_json::from_value::<AgentInfo>(json!({ "id": "claude", "name": "Claude" })).unwrap());
        assert_eq!(title_of(&state, "claude:1", "claude"), "Claude");
        assert_eq!(title_of(&state, "other:1", "other"), "other");
    }

    #[test]
    fn permission_and_question_notice_text() {
        let with_tool = PermissionRequest {
            key: "p1".into(),
            agent_id: "claude".into(),
            session_id: "s1".into(),
            tool_call: Some(PermissionToolCall { title: Some("rm -rf build".into()), ..PermissionToolCall::default() }),
            options: Vec::new(),
        };
        assert_eq!(permission_notice(&with_tool), "Permission needed: rm -rf build");
        let no_tool = PermissionRequest { tool_call: None, ..with_tool };
        assert_eq!(permission_notice(&no_tool), "Permission needed");
        assert_eq!(question_notice("어떤 DB를 쓸까요?"), "The agent has a question: 어떤 DB를 쓸까요?");
        assert_eq!(question_notice("   "), "The agent has a question");
    }

    #[test]
    fn task_transition_notice_cases() {
        let running = task();
        let done = TaskInfo { status: TaskStatus::Done, ..running.clone() };
        let failed = TaskInfo { status: TaskStatus::Failed, ..running.clone() };
        let cancelled = TaskInfo { status: TaskStatus::Cancelled, ..running.clone() };
        assert_eq!(task_transition_notice(Some(&running), &done).as_deref(), Some("코덱스 · 로그인 화면 고치기 finished"));
        assert_eq!(task_transition_notice(Some(&running), &failed).as_deref(), Some("코덱스 · 로그인 화면 고치기 failed"));
        assert_eq!(task_transition_notice(Some(&done), &done), None);
        assert_eq!(task_transition_notice(None, &running), None);
        assert_eq!(task_transition_notice(Some(&running), &cancelled), None);
        assert!(task_transition_notice(None, &done).is_some());
    }

    #[test]
    fn task_stalled_notice_cases() {
        let running = task();
        let stalled = TaskInfo { stalled_since: Some(5), ..running.clone() };
        let failed_stalled = TaskInfo { status: TaskStatus::Failed, stalled_since: Some(5), ..running.clone() };
        assert_eq!(task_stalled_notice(Some(&running), &stalled).as_deref(), Some("코덱스 · 로그인 화면 고치기: not responding"));
        assert_eq!(task_stalled_notice(Some(&stalled), &stalled), None);
        assert_eq!(task_stalled_notice(None, &running), None);
        assert_eq!(task_stalled_notice(None, &failed_stalled), None);
    }

    #[test]
    fn reassign_notice_cases() {
        let running = task();
        let moved = TaskInfo {
            member_name: "제미나이".into(),
            reassigned: vec!["코덱스 → 제미나이 (usage limit)".into()],
            ..running.clone()
        };
        let done_moved = TaskInfo { status: TaskStatus::Done, ..moved.clone() };
        assert_eq!(reassign_notice(Some(&running), &moved).as_deref(), Some("로그인 화면 고치기: handed over to 제미나이 because of a usage limit"));
        assert_eq!(reassign_notice(Some(&moved), &done_moved), None);
    }

    #[test]
    fn parse_settings_defaults_and_keeps_valid_bools() {
        assert_eq!(parse_settings(&Value::Null), NotifySettings::default());
        assert_eq!(
            parse_settings(&json!({ "enabled": false, "task": false, "turn": "nope" })),
            NotifySettings { enabled: false, task: false, ..NotifySettings::default() }
        );
    }

    #[test]
    fn summarize_single_and_multiple() {
        let n = |title: &str, body: &str| Notice {
            kind: NoticeKind::Turn,
            key: format!("k:{title}"),
            title: title.into(),
            body: body.into(),
        };
        let one = n("A", "a");
        assert_eq!(summarize(std::slice::from_ref(&one)), Some(one));
        let many = summarize(&[n("A", "a"), n("B", "b"), n("C", "c"), n("D", "d")]).unwrap();
        assert_eq!(many.key, "k:A");
        assert_eq!(many.title, "A and 3 more");
        assert_eq!(many.body, "a\nb\nc\n…");
    }

    // ---- GPUI integration tests ----

    #[gpui::test]
    fn permission_and_question_notify(cx: &mut TestAppContext) {
        let (h, cx) = setup(cx, |api| {
            put(api, "s1", json!({ "title": "버그 수정" }));
        });
        deliver(
            &h.store,
            "acp-permission",
            json!({
                "key": "p1",
                "agentId": "claude",
                "sessionId": "s1",
                "toolCall": { "title": "cargo test" },
                "options": []
            }),
            cx,
        );
        wait_batch(cx);
        let shown = cx.shown_system_notifications();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].tag.as_ref(), "claude:s1");
        assert_eq!(shown[0].title.as_ref(), "버그 수정");
        assert_eq!(shown[0].body.as_ref(), "Permission needed: cargo test");

        let elicitation = ElicitationRequest {
            key: "e1".into(),
            agent_id: "claude".into(),
            session_id: "s1".into(),
            tool_call_id: None,
            message: "어떤 방식으로 할까요?".into(),
            requested_schema: ElicitationSchema::default(),
            meta: Some(Map::new()),
            late: false,
        };
        deliver(&h.store, "acp-elicitation", serde_json::to_value(elicitation).unwrap(), cx);
        wait_batch(cx);
        let shown = cx.shown_system_notifications();
        assert_eq!(shown.len(), 2);
        assert_eq!(shown[1].body.as_ref(), "The agent has a question: 어떤 방식으로 할까요?");
    }

    #[gpui::test]
    fn turn_end_and_cancel_rules(cx: &mut TestAppContext) {
        let (h, cx) = setup(cx, |_| {});
        let key = new_chat(&h.api, &h.store, "s1", cx);

        send(&h.store, &key, "안녕", cx);
        finish(&h.api, end_turn(), cx);
        wait_batch(cx);
        assert_eq!(cx.shown_system_notifications().len(), 1);
        assert_eq!(cx.shown_system_notifications()[0].body.as_ref(), "Response finished");

        // User-initiated stop produces no notification.
        send(&h.store, &key, "다시", cx);
        h.store.update(cx, |s, cx| s.cancel(&key, cx));
        finish(&h.api, Ok(json!({ "stopReason": "cancelled" })), cx);
        wait_batch(cx);
        assert_eq!(cx.shown_system_notifications().len(), 1);

        // Unrequested cancel still notifies.
        send(&h.store, &key, "또", cx);
        finish(&h.api, Ok(json!({ "stopReason": "cancelled" })), cx);
        wait_batch(cx);
        assert_eq!(cx.shown_system_notifications().len(), 2);
        assert_eq!(cx.shown_system_notifications()[1].body.as_ref(), "Response interrupted");
    }

    #[gpui::test]
    fn failed_task_stalled_reassign_and_lead_limit(cx: &mut TestAppContext) {
        let (h, cx) = setup(cx, |api| {
            put(api, "s1", json!({ "title": "리드 대화", "lead": { "teamId": "auto" } }));
        });
        deliver(&h.store, "task-update", task_json(json!({ "status": "running" })), cx);
        deliver(&h.store, "task-update", task_json(json!({ "status": "failed" })), cx);
        wait_batch(cx);
        let shown = cx.shown_system_notifications();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].title.as_ref(), "리드 대화");
        assert_eq!(shown[0].body.as_ref(), "코덱스 · 로그인 화면 고치기 failed");

        // Stalled and reassignment notices.
        deliver(
            &h.store,
            "task-update",
            task_json(json!({
                "id": "t2",
                "status": "running",
                "stalledSince": 100
            })),
            cx,
        );
        wait_batch(cx);
        assert_eq!(cx.shown_system_notifications()[1].body.as_ref(), "코덱스 · 로그인 화면 고치기: not responding");

        deliver(
            &h.store,
            "task-update",
            task_json(json!({
                "id": "t2",
                "status": "running",
                "memberName": "제미나이",
                "reassigned": ["코덱스 → 제미나이 (usage limit)"]
            })),
            cx,
        );
        wait_batch(cx);
        assert_eq!(cx.shown_system_notifications()[2].body.as_ref(), "로그인 화면 고치기: handed over to 제미나이 because of a usage limit");

        // Lead turn hitting usage limit sends LEAD_LIMIT_NOTICE instead of the raw error.
        h.api.opens.borrow().last().unwrap().give(opened("s1"));
        cx.run_until_parked();
        send(&h.store, "claude:s1", "계속", cx);
        finish(&h.api, Err(hub_error("You've hit your usage limit")), cx);
        wait_batch(cx);
        assert_eq!(cx.shown_system_notifications()[3].body.as_ref(), LEAD_LIMIT_NOTICE);
    }

    #[gpui::test]
    fn focused_window_suppresses_and_drops_batch(cx: &mut TestAppContext) {
        let (h, cx) = setup(cx, |api| {
            put(api, "s1", json!({ "title": "작업 중" }));
        });
        // Active at event time -> ignored.
        cx.update(|window, _| window.activate_window());
        deliver(
            &h.store,
            "acp-permission",
            json!({ "key": "p1", "agentId": "claude", "sessionId": "s1", "options": [] }),
            cx,
        );
        wait_batch(cx);
        assert!(cx.shown_system_notifications().is_empty());

        // Deactivated at event time, re-activated before batch flushes -> dropped.
        cx.deactivate_window();
        deliver(
            &h.store,
            "acp-permission",
            json!({ "key": "p2", "agentId": "claude", "sessionId": "s1", "options": [] }),
            cx,
        );
        cx.update(|window, _| window.activate_window());
        wait_batch(cx);
        assert!(cx.shown_system_notifications().is_empty());
    }

    #[gpui::test]
    fn restored_chats_do_not_notify(cx: &mut TestAppContext) {
        let (_h, cx) = setup(cx, |api| {
            put(
                api,
                "s1",
                json!({
                    "title": "이전 대화",
                    "lead": { "teamId": "auto" },
                    "tasks": [task_json(json!({ "status": "done" }))]
                }),
            );
        });
        wait_batch(cx);
        assert!(cx.shown_system_notifications().is_empty());
    }

    #[gpui::test]
    fn coalesces_burst_and_respects_each_switch(cx: &mut TestAppContext) {
        let (h, cx) = setup(cx, |api| {
            put(api, "s1", json!({ "title": "첫 대화" }));
            put(api, "s2", json!({ "title": "둘째 대화" }));
        });
        deliver(
            &h.store,
            "acp-permission",
            json!({ "key": "p1", "agentId": "claude", "sessionId": "s1", "toolCall": { "title": "ls" }, "options": [] }),
            cx,
        );
        cx.executor().advance_clock(Duration::from_millis(1000));
        cx.run_until_parked();
        deliver(
            &h.store,
            "task-update",
            task_json(json!({ "leadSessionId": "s2", "status": "done" })),
            cx,
        );
        assert!(cx.shown_system_notifications().is_empty());
        cx.executor().advance_clock(Duration::from_millis(500));
        cx.run_until_parked();
        let shown = cx.shown_system_notifications();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].tag.as_ref(), "claude:s1");
        assert_eq!(shown[0].title.as_ref(), "첫 대화 and 1 more");
        assert_eq!(
            shown[0].body.as_ref(),
            "Permission needed: ls\n코덱스 · 로그인 화면 고치기 finished"
        );

        // Master switch off blocks everything.
        set_settings(NotifySettings { enabled: false, ..NotifySettings::default() }, cx);
        deliver(
            &h.store,
            "acp-permission",
            json!({ "key": "p2", "agentId": "claude", "sessionId": "s1", "options": [] }),
            cx,
        );
        wait_batch(cx);
        assert_eq!(cx.shown_system_notifications().len(), 1);

        // Each per-kind switch gates only its own kind.
        set_settings(NotifySettings { turn: false, ..NotifySettings::default() }, cx);
        h.store.update(cx, |s, cx| {
            s.apply(Action::Attached { key: "claude:s1".into(), config_options: vec![], modes: None }, cx);
        });
        send(&h.store, "claude:s1", "턴", cx);
        finish(&h.api, end_turn(), cx);
        wait_batch(cx);
        assert_eq!(cx.shown_system_notifications().len(), 1);

        set_settings(NotifySettings { permission: false, ..NotifySettings::default() }, cx);
        deliver(&h.store, "acp-permission", json!({ "key": "p3", "agentId": "claude", "sessionId": "s1", "options": [] }), cx);
        wait_batch(cx);
        assert_eq!(cx.shown_system_notifications().len(), 1);

        set_settings(NotifySettings { task: false, ..NotifySettings::default() }, cx);
        deliver(&h.store, "task-update", task_json(json!({ "id": "t9", "leadSessionId": "s1", "status": "failed" })), cx);
        wait_batch(cx);
        assert_eq!(cx.shown_system_notifications().len(), 1);

        set_settings(NotifySettings { limit: false, ..NotifySettings::default() }, cx);
        deliver(
            &h.store,
            "task-update",
            task_json(json!({ "id": "t9", "leadSessionId": "s1", "status": "running", "reassigned": ["a → b"] })),
            cx,
        );
        wait_batch(cx);
        assert_eq!(cx.shown_system_notifications().len(), 1);

        // Re-enabling limit allows it again.
        set_settings(NotifySettings::default(), cx);
        deliver(
            &h.store,
            "task-update",
            task_json(json!({ "id": "t9", "leadSessionId": "s1", "status": "running", "reassigned": ["a → b", "b → c"] })),
            cx,
        );
        wait_batch(cx);
        assert_eq!(cx.shown_system_notifications().len(), 2);
    }

    #[gpui::test]
    fn clicking_notification_activates_window_and_opens_first_chat(cx: &mut TestAppContext) {
        let (h, cx) = setup(cx, |api| {
            put(api, "s1", json!({ "title": "첫 대화" }));
            put(api, "s2", json!({ "title": "둘째 대화" }));
        });
        h.frame.update(cx, |frame, cx| frame.open("claude:s2", cx));
        cx.deactivate_window();
        assert!(cx.update(|_, cx| cx.active_window()).is_none());

        deliver(
            &h.store,
            "acp-permission",
            json!({ "key": "p1", "agentId": "claude", "sessionId": "s1", "options": [] }),
            cx,
        );
        deliver(
            &h.store,
            "task-update",
            task_json(json!({ "leadSessionId": "s2", "status": "done" })),
            cx,
        );
        wait_batch(cx);
        let tag = cx.shown_system_notifications()[0].tag.clone();
        assert_eq!(tag.as_ref(), "claude:s1");

        cx.simulate_system_notification_response(SystemNotificationResponse { tag, action_id: None });
        cx.run_until_parked();
        assert!(cx.update(|_, cx| cx.active_window()).is_some());
        assert_eq!(
            h.store.read_with(cx, |store, _| store.state.active_key.as_deref().map(str::to_owned)),
            Some("claude:s1".to_owned())
        );
        assert!(h.frame.read_with(cx, |frame, _| frame.tabs.has("claude:s1")));
    }
}
