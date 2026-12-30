//! Agent updates against a pretend bridge API, in the real window.

use std::{cell::RefCell, prelude::v1::test};

use baton_bridge::{AgentRuntime, AgentUpdate, AgentVersion, SystemAgent, UpdateOutcome};
use baton_model::AppState;
use gpui::{AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext};
use gpui_component::{Root, WindowExt as _};
use serde_json::json;

use super::*;
use crate::{
    commands,
    notices::{self, NewNotice, Tone},
    settings::{self, SettingsTab},
    shell,
    shell_demo::sample,
    shell_frame::Frame,
    shell_saved::Saved,
    store::{
        Store,
        tests::{FakeApi, Later, fake as fake_store, open as open_store},
    },
};

type Calls<A, T> = RefCell<Vec<(A, Later<Result<T, String>>)>>;
type Replies<T> = RefCell<Vec<Later<Result<T, String>>>>;

#[derive(Default)]
struct FakeAgentUpdatesApi {
    versions: Replies<Vec<AgentVersion>>,
    checks: Replies<Vec<AgentUpdate>>,
    updates: Calls<(String, String), UpdateOutcome>,
    runtimes: Calls<(String, AgentRuntime), ()>,
    installs: Calls<String, ()>,
}

impl AgentUpdatesApi for FakeAgentUpdatesApi {
    fn versions(&self) -> Reply<Result<Vec<AgentVersion>, String>> {
        let r = Later::new();
        self.versions.borrow_mut().push(r.clone());
        Box::pin(r)
    }

    fn check(&self) -> Reply<Result<Vec<AgentUpdate>, String>> {
        let r = Later::new();
        self.checks.borrow_mut().push(r.clone());
        Box::pin(r)
    }

    fn update(&self, agent_id: String, version: String) -> Reply<Result<UpdateOutcome, String>> {
        let r = Later::new();
        self.updates.borrow_mut().push(((agent_id, version), r.clone()));
        Box::pin(r)
    }

    fn set_runtime(&self, agent_id: String, runtime: AgentRuntime) -> Reply<Result<(), String>> {
        let r = Later::new();
        self.runtimes.borrow_mut().push(((agent_id, runtime), r.clone()));
        Box::pin(r)
    }

    fn install(&self, agent_id: String) -> Reply<Result<(), String>> {
        let r = Later::new();
        self.installs.borrow_mut().push((agent_id, r.clone()));
        Box::pin(r)
    }
}

fn ver(id: &str, name: &str, runtime: AgentRuntime, version: Option<&str>, system: Option<SystemAgent>) -> AgentVersion {
    AgentVersion {
        agent_id: id.into(),
        name: name.into(),
        runtime,
        version: version.map(Into::into),
        system,
        tested: "0.120.1".into(),
    }
}

fn upd(id: &str, name: &str, current: &str, latest: &str) -> AgentUpdate {
    AgentUpdate {
        agent_id: id.into(),
        name: name.into(),
        current: current.into(),
        latest: Some(latest.into()),
        newer: true,
    }
}

fn quiet() -> AppState {
    let mut state = sample();
    for session in &mut state.sessions {
        session.busy = false;
        session.tasks.clear();
    }
    state
}

struct Opened {
    api: Rc<FakeAgentUpdatesApi>,
    store: Entity<Store>,
    frame: Entity<Frame>,
    agent_updates: Entity<AgentUpdates>,
}

fn open(cx: &mut TestAppContext) -> (Opened, &mut VisualTestContext) {
    let store = cx.new(|_| Store::offline(quiet()));
    open_with_store(store, cx)
}

fn open_with_store(store: Entity<Store>, cx: &mut TestAppContext) -> (Opened, &mut VisualTestContext) {
    cx.update(gpui_component::init);
    cx.update(|cx| notices::install(None, cx));
    let api = Rc::new(FakeAgentUpdatesApi::default());
    let frame = cx.new(|cx| Frame::new(store.clone(), Saved::default(), None, cx));
    let agent_updates = frame.read_with(cx, |frame, _| frame.agent_updates.clone());
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = shell::test_view(frame.clone(), window, cx);
        Root::new(view, window, cx)
    });
    agent_updates.update(cx, |au, cx| au.connect(api.clone(), cx));
    cx.run_until_parked();
    (Opened { api, store, frame, agent_updates }, cx)
}

impl Opened {
    fn wait(&self, time: Duration, cx: &mut VisualTestContext) {
        cx.executor().advance_clock(time);
        cx.run_until_parked();
    }

    fn give_versions(&self, list: Vec<AgentVersion>, cx: &mut VisualTestContext) {
        self.api.versions.borrow().last().expect("versions request").give(Ok(list));
        cx.run_until_parked();
    }

    fn give_check(&self, result: Result<Vec<AgentUpdate>, String>, cx: &mut VisualTestContext) {
        self.api.checks.borrow().last().expect("check request").give(result);
        cx.run_until_parked();
    }

    fn notifications(&self, cx: &mut VisualTestContext) -> usize {
        cx.update(|window, cx| window.notifications(cx).len())
    }

    fn notice_by_key(&self, key: &str, cx: &mut VisualTestContext) -> Option<notices::Notice> {
        cx.update(|_, cx| {
            notices::global(cx)
                .and_then(|n| n.read(cx).iter().find(|item| item.key.as_deref() == Some(key)).cloned())
        })
    }

    fn all_notices(&self, cx: &mut VisualTestContext) -> Vec<notices::Notice> {
        cx.update(|_, cx| notices::global(cx).map(|n| n.read(cx).iter().cloned().collect()).unwrap_or_default())
    }

    fn emit_install(&self, agent_id: &str, state: &str, version: &str, error: Option<&str>, cx: &mut VisualTestContext) {
        let payload = json!({
            "agentId": agent_id,
            "state": state,
            "version": version,
            "error": error,
        });
        self.store.update(cx, |store, cx| store.receive(vec![("agent-install".into(), payload)], cx));
        cx.run_until_parked();
    }
}

#[gpui::test]
fn first_check_posts_notice_and_one_toast_and_repeat_posts_nothing(cx: &mut TestAppContext) {
    let (app, cx) = open(cx);
    app.give_versions(vec![ver("claude", "Claude Code", AgentRuntime::Baton, Some("0.120.1"), None)], cx);

    assert_eq!(app.api.checks.borrow().len(), 0);
    app.wait(FIRST_CHECK, cx);
    assert_eq!(app.api.checks.borrow().len(), 1);
    app.give_check(Ok(vec![upd("claude", "Claude Code", "0.120.1", "0.121.0")]), cx);

    // One notice posted (with action and agents target) + one brief toast (not double-recorded).
    let notice = app.notice_by_key("agent-update:claude", cx).expect("notice posted");
    assert_eq!(notice.title.as_deref(), Some("Claude Code 0.121.0 is available"));
    assert_eq!(notice.body, "You have 0.120.1.");
    assert_eq!(notice.target, Target::Settings("agents"));
    assert!(notice.action.is_some());
    assert_eq!(app.all_notices(cx).len(), 1, "toast::brief did not record a second notice");
    assert_eq!(app.notifications(cx), 1);

    // Mark notice read; second check with the same version posts nothing and keeps it read.
    cx.update(|_, cx| notices::mark_read_by_key("agent-update:claude", cx));
    app.wait(NEXT_CHECK, cx);
    assert_eq!(app.api.checks.borrow().len(), 2);
    app.give_check(Ok(vec![upd("claude", "Claude Code", "0.120.1", "0.121.0")]), cx);
    let notice = app.notice_by_key("agent-update:claude", cx).expect("notice stays");
    assert!(notice.read, "same version must not make it unread again");
    assert_eq!(app.all_notices(cx).len(), 1);
    assert_eq!(app.notifications(cx), 0, "the first toast has gone and there is no second one");
}

#[gpui::test]
fn notice_action_updates_success_withdraws_and_reports_old_running(cx: &mut TestAppContext) {
    let (app, cx) = open(cx);
    app.give_versions(vec![ver("claude", "Claude Code", AgentRuntime::Baton, Some("0.120.1"), None)], cx);
    app.wait(FIRST_CHECK, cx);
    app.give_check(Ok(vec![upd("claude", "Claude Code", "0.120.1", "0.121.0")]), cx);

    let action = app.notice_by_key("agent-update:claude", cx).unwrap().action.unwrap();
    cx.update(|window, cx| (action.run)(window, cx));
    // Second update attempt while in flight is ignored.
    app.agent_updates.update(cx, |au, cx| au.update("claude", cx));
    cx.run_until_parked();
    assert_eq!(app.api.updates.borrow().len(), 1);
    assert_eq!(app.api.updates.borrow()[0].0, ("claude".into(), "0.121.0".into()));

    // Resolve with old_still_running = true.
    app.api.updates.borrow()[0].1.give(Ok(UpdateOutcome { old_still_running: true }));
    cx.run_until_parked();

    assert!(app.notice_by_key("agent-update:claude", cx).is_none(), "offer notice withdrawn");
    assert!(app.agent_updates.read_with(cx, |au, _| au.available("claude").is_none()));
    assert!(app.agent_updates.read_with(cx, |au, _| au.is_old_running("claude")));
    let notices = app.all_notices(cx);
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].tone, Tone::Success);
    assert!(notices[0].body.contains("Claude Code was updated to 0.121.0"), "{}", notices[0].body);
    assert!(notices[0].body.contains("old version"), "{}", notices[0].body);

    // Another update with old_still_running = false produces the shorter success text.
    app.wait(NEXT_CHECK, cx);
    app.give_check(Ok(vec![upd("claude", "Claude Code", "0.121.0", "0.122.0")]), cx);
    app.agent_updates.update(cx, |au, cx| au.update("claude", cx));
    cx.run_until_parked();
    app.api.updates.borrow()[1].1.give(Ok(UpdateOutcome { old_still_running: false }));
    cx.run_until_parked();
    assert!(!app.agent_updates.read_with(cx, |au, _| au.is_old_running("claude")));
    let latest = &app.all_notices(cx)[0];
    assert_eq!(latest.body, "Claude Code was updated to 0.122.0");
}

#[gpui::test]
fn failed_update_keeps_offer_and_pushes_error(cx: &mut TestAppContext) {
    let (app, cx) = open(cx);
    app.give_versions(vec![ver("codex", "Codex", AgentRuntime::Baton, Some("2.18.0"), None)], cx);
    app.wait(FIRST_CHECK, cx);
    app.give_check(Ok(vec![upd("codex", "Codex", "2.18.0", "2.19.0")]), cx);

    app.agent_updates.update(cx, |au, cx| au.update("codex", cx));
    cx.run_until_parked();
    app.api.updates.borrow()[0].1.give(Err("network timeout".into()));
    cx.run_until_parked();

    assert!(app.agent_updates.read_with(cx, |au, _| au.available("codex").is_some()), "offer stays");
    assert!(app.notice_by_key("agent-update:codex", cx).is_some(), "offer notice stays");
    assert_eq!(app.agent_updates.read_with(cx, |au, _| au.error("codex").map(str::to_owned)), Some("network timeout".into()));
    let error_notice = app.all_notices(cx).into_iter().find(|n| n.tone == Tone::Error).expect("error pushed");
    assert_eq!(error_notice.body, "network timeout");
}

#[gpui::test]
fn system_dsh_gets_no_offer_while_system_claude_still_does(cx: &mut TestAppContext) {
    let (app, cx) = open(cx);
    // Simulate a stale saved notice from a previous run for dsh.
    cx.update(|_, cx| {
        notices::post(NewNotice::info("old").key("agent-update:dsh"), cx);
    });
    app.give_versions(
        vec![
            ver(
                "dsh",
                "DeepSeek (dsh)",
                AgentRuntime::System,
                Some("0.2.1"),
                Some(SystemAgent { path: "/usr/local/bin/dsh".into(), version: Some("0.2.1".into()) }),
            ),
            ver(
                "claude",
                "Claude Code",
                AgentRuntime::System,
                Some("0.120.1"),
                Some(SystemAgent { path: "/usr/local/bin/claude".into(), version: Some("2.1.0".into()) }),
            ),
        ],
        cx,
    );
    assert!(app.notice_by_key("agent-update:dsh", cx).is_none(), "stale dsh notice cleared");

    app.wait(FIRST_CHECK, cx);
    app.give_check(
        Ok(vec![
            upd("dsh", "DeepSeek (dsh)", "0.2.1", "0.3.0"),
            upd("claude", "Claude Code", "0.120.1", "0.121.0"),
        ]),
        cx,
    );

    assert!(app.agent_updates.read_with(cx, |au, _| au.available("dsh").is_none()));
    assert!(app.notice_by_key("agent-update:dsh", cx).is_none());
    assert!(app.agent_updates.read_with(cx, |au, _| au.available("claude").is_some()));
    assert!(app.notice_by_key("agent-update:claude", cx).is_some());
    assert_eq!(app.notifications(cx), 1);
}

#[gpui::test]
fn several_agents_produce_one_toast_and_check_command_opens_settings(cx: &mut TestAppContext) {
    let (app, cx) = open(cx);
    app.give_versions(
        vec![
            ver("claude", "Claude Code", AgentRuntime::Baton, Some("0.120.1"), None),
            ver("codex", "Codex", AgentRuntime::Baton, Some("2.18.0"), None),
        ],
        cx,
    );
    app.wait(FIRST_CHECK, cx);
    app.give_check(
        Ok(vec![
            upd("claude", "Claude Code", "0.120.1", "0.121.0"),
            upd("codex", "Codex", "2.18.0", "2.19.0"),
        ]),
        cx,
    );

    // Two notices (one per agent), but only ONE toast.
    assert!(app.notice_by_key("agent-update:claude", cx).is_some());
    assert!(app.notice_by_key("agent-update:codex", cx).is_some());
    assert_eq!(app.all_notices(cx).len(), 2);
    assert_eq!(app.notifications(cx), 1);

    // Clicking the toast action opens the Settings dialog on Agents.
    let btn = cx.debug_bounds("toast-action").expect("toast action button").center();
    cx.simulate_click(btn, Modifiers::default());
    cx.run_until_parked();
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
    cx.update(|window, cx| window.close_dialog(cx));
    cx.run_until_parked();

    // Command palette entry checks and opens settings.
    let cmd = cx
        .update(|_, cx| commands::find(&app.frame, "Check for agent updates", cx))
        .into_iter()
        .find(|(c, _)| c.id == "help.checkAgentUpdates")
        .expect("command registered")
        .0;
    cx.update(|window, cx| cmd.execute(&app.frame, window, cx));
    cx.run_until_parked();
    assert_eq!(app.api.checks.borrow().len(), 2);
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
}

#[gpui::test]
fn install_events_update_connecting_pane_settings_and_background_failure(cx: &mut TestAppContext) {
    let store_api: Rc<FakeApi> = fake_store();
    *store_api.agents.borrow_mut() = vec![
        serde_json::from_value(json!({
            "id": "claude",
            "name": "Claude Code",
            "installed": true,
            "install": { "url": "https://nodejs.org", "note": "", "missing": [], "managed": true }
        }))
        .unwrap(),
    ];
    let store = open_store(&store_api, None, cx);
    let folder = store_api.folder();
    let (app, cx) = open_with_store(store.clone(), cx);
    app.give_versions(vec![ver("claude", "Claude Code", AgentRuntime::Baton, Some("0.120.1"), None)], cx);

    // Put the window in connecting state for claude.
    store.update(cx, |s, cx| {
        s.pretend_connecting(folder.clone(), "claude".into());
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("pane-connecting").is_some());
    assert!(cx.debug_bounds("pane-downloading").is_none());

    // Emit installing -> connecting pane switches to Downloading.
    app.emit_install("claude", "installing", "0.120.1", None, cx);
    assert_eq!(app.agent_updates.read_with(cx, |au, _| au.installing("claude").map(str::to_owned)), Some("0.120.1".into()));
    assert!(cx.debug_bounds("pane-downloading").is_some());
    assert!(cx.debug_bounds("pane-connecting").is_none());

    // Open Agents settings tab: Versions row shows installing spinner.
    cx.update(|window, cx| settings::open(&app.frame, SettingsTab::Agents, window, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("version-installing-claude").is_some());

    // Done clears installing in settings and connecting pane, and reloads versions.
    let before_versions = app.api.versions.borrow().len();
    app.emit_install("claude", "done", "0.120.1", None, cx);
    assert!(app.agent_updates.read_with(cx, |au, _| au.installing("claude").is_none()));
    assert!(cx.debug_bounds("version-installing-claude").is_none());
    assert!(cx.debug_bounds("pane-connecting").is_some());
    assert!(cx.debug_bounds("pane-downloading").is_none());
    assert_eq!(app.api.versions.borrow().len(), before_versions + 1);

    // A background failure not started here pushes an error notice + toast.
    app.emit_install("claude", "failed", "0.120.1", Some("disk full"), cx);
    let err = app.all_notices(cx).into_iter().find(|n| n.tone == Tone::Error).expect("background failure notice");
    assert_eq!(err.body, "disk full");
    assert_eq!(err.target, Target::Settings("agents"));
    assert_eq!(app.notifications(cx), 1);
}

#[gpui::test]
fn stale_notice_withdrawn_when_check_finds_none_and_auto_error_is_silent(cx: &mut TestAppContext) {
    let (app, cx) = open(cx);
    cx.update(|_, cx| {
        notices::post(NewNotice::info("old offer").key("agent-update:claude"), cx);
    });
    app.give_versions(vec![ver("claude", "Claude Code", AgentRuntime::Baton, Some("0.121.0"), None)], cx);

    // Automatic check fails silently.
    app.wait(FIRST_CHECK, cx);
    app.give_check(Err("offline".into()), cx);
    assert_eq!(app.notifications(cx), 0);
    assert!(app.notice_by_key("agent-update:claude", cx).is_some());

    // Next check returns empty -> withdraws stale notice; user check up to date posts no toast.
    app.agent_updates.update(cx, |au, cx| au.check(true, cx));
    cx.run_until_parked();
    app.give_check(Ok(vec![]), cx);
    assert!(app.notice_by_key("agent-update:claude", cx).is_none());
    assert_eq!(app.notifications(cx), 0);
    assert!(app.agent_updates.read_with(cx, |au, _| au.checked()));

    // User check failure pushes an error toast.
    app.agent_updates.update(cx, |au, cx| au.check(true, cx));
    cx.run_until_parked();
    app.give_check(Err("registry down".into()), cx);
    assert_eq!(app.notifications(cx), 1);
    assert_eq!(app.agent_updates.read_with(cx, |au, _| au.check_error().map(str::to_owned)), Some("registry down".into()));
}
