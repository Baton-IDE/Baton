//! Tests for [`ExtHost`] and its integration with `Frame`, `Code`, `SideView`, and `commands`.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    prelude::v1::test,
    rc::Rc,
    time::{Duration, Instant},
};

use baton_bridge::{Answer, Ask, ExtEvent, Key, Secret, Work};
use baton_core::extensions::InstalledExtension;
use baton_ext::{
    page::{Body, Tone},
    protocol::{Call, Level},
};
use baton_model::AppState;
use gpui::{Entity, TestAppContext};
use serde_json::{Value, json};

use super::*;
use crate::{
    code::{Doc, DocKind, tests::TempFolder},
    commands,
    ext_part::Part,
    prefs::Prefs,
    shell_frame::{ExtViewId, Frame, SideView},
    shell_saved::Saved,
    store::{Store, tests::Later},
    store_api::Reply,
};

type StartRecord = (String, String, Option<String>, Later<Result<(), String>>);
type CallRecord = (String, Call, Later<Result<Value, String>>);
type SaveRecord = (String, Option<Value>, Later<Result<(), String>>);

#[derive(Default)]
pub struct FakeExtApi {
    starts: RefCell<Vec<StartRecord>>,
    stops: RefCell<Vec<String>>,
    folders: RefCell<Vec<Option<String>>>,
    calls: RefCell<Vec<CallRecord>>,
    replies: RefCell<Vec<(u64, Result<Value, String>)>>,
    answers: RefCell<Vec<(u64, Answer)>>,
    events: RefCell<Vec<(String, Value)>>,
    /// The tabs the user closed, by extension.
    closed: RefCell<Vec<(String, Value)>>,
    /// What [`ExtHostApi::settings`] gives.
    pub values: RefCell<Map<String, Value>>,
    pub setting_reads: Cell<usize>,
    /// The settings that were to be saved: id, value and the reply.
    pub saves: RefCell<Vec<SaveRecord>>,
    pub close_calls: Cell<usize>,
}

impl FakeExtApi {
    pub fn start_count(&self, ext: &str) -> usize {
        self.starts.borrow().iter().filter(|(e, _, _, _)| e == ext).count()
    }

    pub fn close_count(&self) -> usize {
        self.close_calls.get()
    }

    pub fn call_count(&self) -> usize {
        self.calls.borrow().len()
    }

    fn resolve_last_start(&self, result: Result<(), String>) {
        self.starts.borrow().last().expect("no start call").3.give(result);
    }

    /// The commands that were started, with what they were given.
    pub fn commands(&self) -> Vec<(String, Value, Value)> {
        let calls = self.calls.borrow();
        let command = |call: &CallRecord| match &call.1 {
            Call::Command { command, args, values, .. } => Some((command.clone(), args.clone(), values.clone().into())),
            Call::View { .. } | Call::Decorate { .. } | Call::Complete { .. } => None,
        };
        calls.iter().filter_map(command).collect()
    }

    /// The files that were to be painted: the number of the call, the decorator and the file.
    pub fn decorated(&self) -> Vec<(usize, String, DecoratedFile)> {
        let calls = self.calls.borrow();
        let one = |(at, call): (usize, &CallRecord)| match &call.1 {
            Call::Decorate { decorator, file } => Some((at, decorator.clone(), file.clone())),
            _ => None,
        };
        calls.iter().enumerate().filter_map(one).collect()
    }

    /// What was asked to complete a code: the number of the call, the completer and the code.
    pub fn completed(&self) -> Vec<(usize, String, CompletedCode)> {
        let calls = self.calls.borrow();
        let one = |(at, call): (usize, &CallRecord)| match &call.1 {
            Call::Complete { completer, code } => Some((at, completer.clone(), code.clone())),
            _ => None,
        };
        calls.iter().enumerate().filter_map(one).collect()
    }

    /// What was selected in the page's codes for each command.
    pub fn selections(&self) -> Vec<Value> {
        let calls = self.calls.borrow();
        let one = |call: &CallRecord| match &call.1 {
            Call::Command { selections, .. } => Some(json!(selections)),
            _ => None,
        };
        calls.iter().filter_map(one).collect()
    }

    /// The cell edits sent with commands, in order (`None` for non-edit commands).
    pub fn edits(&self) -> Vec<Option<baton_ext::protocol::CellEdit>> {
        let calls = self.calls.borrow();
        let one = |call: &CallRecord| match &call.1 {
            Call::Command { edit, .. } => Some(edit.clone()),
            _ => None,
        };
        calls.iter().filter_map(one).collect()
    }

    pub fn resolve_call(&self, index: usize, result: Result<Value, String>) {
        self.calls.borrow()[index].2.give(result);
    }

    /// The answers to Baton's own questions, each time one was given. The values of passwords and keys are shown.
    pub fn answers(&self) -> Vec<(u64, String)> {
        let words = |answer: &Answer| match answer {
            Answer::Secret(Secret(value)) => format!("Secret {value}"),
            Answer::Key(Key(key)) => format!("Key {}", key[0]),
            Answer::Path(path) => format!("Path {}", path.display()),
            other => format!("{other:?}"),
        };
        self.answers.borrow().iter().map(|(id, answer)| (*id, words(answer))).collect()
    }

    pub fn starts(&self) -> usize {
        self.starts.borrow().len()
    }

    pub fn stops(&self) -> usize {
        self.stops.borrow().len()
    }

    fn reply_counts(&self) -> HashMap<u64, usize> {
        let mut counts = HashMap::new();
        for (id, _) in self.replies.borrow().iter() {
            *counts.entry(*id).or_insert(0) += 1;
        }
        counts
    }

    pub fn reply_for(&self, id: u64) -> Option<Result<Value, String>> {
        self.replies.borrow().iter().find(|(rid, _)| *rid == id).map(|(_, res)| res.clone())
    }
}

impl ExtHostApi for FakeExtApi {
    fn start(&self, ext: String, main: String, folder: Option<String>) -> Reply<Result<(), String>> {
        let later = Later::new();
        self.starts.borrow_mut().push((ext, main, folder, later.clone()));
        Box::pin(later)
    }

    fn stop(&self, ext: &str) {
        self.stops.borrow_mut().push(ext.to_owned());
    }

    fn set_folder(&self, folder: Option<String>) {
        self.folders.borrow_mut().push(folder);
    }

    fn call(&self, ext: &str, call: Call) -> Reply<Result<Value, String>> {
        let later = Later::new();
        self.calls.borrow_mut().push((ext.to_owned(), call, later.clone()));
        Box::pin(later)
    }

    fn reply(&self, id: u64, result: Result<Value, String>) {
        self.replies.borrow_mut().push((id, result));
    }

    fn answer(&self, id: u64, answer: Answer) {
        self.answers.borrow_mut().push((id, answer));
    }

    fn event(&self, name: &str, data: Value) {
        self.events.borrow_mut().push((name.to_owned(), data));
    }

    fn view_closed(&self, ext: &str, data: Value) {
        self.closed.borrow_mut().push((ext.to_owned(), data));
    }

    fn settings(&self, _: &str) -> Reply<Result<Map<String, Value>, String>> {
        self.setting_reads.set(self.setting_reads.get() + 1);
        let values = self.values.borrow().clone();
        Box::pin(async move { Ok(values) })
    }

    fn set_setting(&self, _: &str, id: &str, value: Option<Value>) -> Reply<Result<(), String>> {
        let later = Later::new();
        self.saves.borrow_mut().push((id.to_owned(), value, later.clone()));
        Box::pin(later)
    }

    fn close(&self) {
        self.close_calls.set(self.close_calls.get() + 1);
    }
}

struct FakeClock {
    now: Rc<Cell<Instant>>,
}

impl FakeClock {
    fn new() -> Self {
        Self { now: Rc::new(Cell::new(Instant::now())) }
    }

    fn clock(&self) -> Clock {
        let now = self.now.clone();
        Rc::new(move || now.get())
    }

    fn advance(&self, by: Duration) {
        self.now.set(self.now.get() + by);
    }
}

fn todo_ext(enabled: bool) -> InstalledExtension {
    let manifest = json!({
        "id": "todo-ext",
        "name": "TODO 모아보기",
        "version": "1.0.0",
        "contributes": {
            "code": { "api": 1, "main": "main.js" },
            "views": [
                { "id": "todos", "title": "TODO", "icon": "list-checks", "place": "side" },
                { "id": "detail", "title": "상세", "icon": "file-text", "place": "tab" }
            ],
            "commands": [
                { "id": "todos.refresh", "title": "TODO 새로고침" }
            ]
        }
    });
    InstalledExtension {
        manifest: serde_json::from_value(manifest).unwrap(),
        enabled,
        installed_at: 1,
        source: String::new(),
        granted: Default::default(),
        origins: Default::default(),
    }
}

fn other_ext() -> InstalledExtension {
    let manifest = json!({
        "id": "other-ext",
        "name": "다른 확장",
        "version": "1.0.0",
        "contributes": {
            "code": { "api": 1, "main": "other.js" },
            "views": [
                { "id": "panel", "title": "다른 탭", "place": "tab" }
            ]
        }
    });
    InstalledExtension {
        manifest: serde_json::from_value(manifest).unwrap(),
        enabled: true,
        installed_at: 1,
        source: String::new(),
        granted: Default::default(),
        origins: Default::default(),
    }
}

fn list_page(title: Option<&str>, row_title: &str) -> Value {
    json!({
        "title": title,
        "body": {
            "type": "list",
            "rows": [{ "id": "1", "title": row_title }]
        }
    })
}

/// One that paints in files, with this granted.
pub fn painter(granted: Value) -> InstalledExtension {
    let manifest = json!({
        "id": "painter",
        "name": "Painter",
        "version": "1.0.0",
        "contributes": {
            "code": { "api": 1, "main": "main.js", "permissions": { "editor.active": true, "files.read": ["**"] } },
            "decorations": [{ "id": "rainbow", "title": "Indent rainbow" }]
        }
    });
    InstalledExtension {
        manifest: serde_json::from_value(manifest).unwrap(),
        enabled: true,
        installed_at: 1,
        source: String::new(),
        granted: granted.as_object().unwrap().clone(),
        origins: Default::default(),
    }
}

struct Harness {
    frame: Entity<Frame>,
    host: Entity<ExtHost>,
    api: Rc<FakeExtApi>,
    clock: FakeClock,
    events: Rc<RefCell<Vec<ExtHostEvent>>>,
}

fn setup(folder: Option<&str>, installed: Vec<InstalledExtension>, cx: &mut TestAppContext) -> Harness {
    let mut state = AppState::default();
    if let Some(folder) = folder {
        state.workspaces.push(folder.to_owned());
        state.workspace = Some(folder.to_owned());
    }
    let store = cx.new(|_| Store::offline(state));
    let frame = cx.new(|cx| Frame::new(store, Saved::default(), None, cx));
    let api = Rc::new(FakeExtApi::default());
    let clock = FakeClock::new();
    let events = Rc::new(RefCell::new(Vec::new()));
    let host = frame.read_with(cx, |frame, _| frame.ext_host.clone());
    let events_sub = events.clone();
    cx.update(|cx| {
        cx.subscribe(&host, move |_, event: &ExtHostEvent, _| {
            events_sub.borrow_mut().push(event.clone());
        })
        .detach();
    });
    host.update(cx, |host, cx| {
        host.connect_fake(api.clone(), Work::inline());
        host.set_clock(clock.clock());
        host.sync_installed(&installed, true, cx);
    });
    cx.run_until_parked();
    Harness { frame, host, api, clock, events }
}

/// A part of the side view `todos`, whose extension runs and was asked for the page (call 0).
fn running_part(path: &str, cx: &mut TestAppContext) -> (Part, Rc<FakeExtApi>) {
    let Harness { host, api, .. } = setup(Some("/ws"), vec![todo_ext(true)], cx);
    let key = PageKey::side("todo-ext", "todos");
    host.update(cx, |host, cx| host.set_visible(HashSet::from([key.clone()]), cx));
    cx.run_until_parked();
    api.resolve_last_start(Ok(()));
    host.update(cx, |host, cx| host.on_event(ExtEvent::Started { ext: "todo-ext".into() }, cx));
    cx.run_until_parked();
    (Part { host, key, path: path.to_owned() }, api)
}

/// For the tests of the views in `ext_*.rs`: the part at `path` of `page`, which the extension just sent.
/// What the part starts is in [`FakeExtApi::commands`].
pub fn shown_part(page: Value, path: &str, cx: &mut TestAppContext) -> (Part, Rc<Page>, Rc<FakeExtApi>) {
    let (part, api) = running_part(path, cx);
    api.resolve_call(0, Ok(page));
    cx.run_until_parked();
    let shown = part.host.read_with(cx, |host, _| host.page(&part.key.ext, &part.key.view, &part.key.key));
    (part, shown.page.expect("the page can't be read"), api)
}

#[gpui::test]
fn lazy_start_runs_only_when_view_shown_or_command_invoked(cx: &mut TestAppContext) {
    let Harness { host, api, .. } = setup(Some("/ws"), vec![todo_ext(true)], cx);

    // Installed and enabled, but not shown: must remain Idle with zero starts.
    assert_eq!(host.read_with(cx, |h, _| h.state("todo-ext")), ExtState::Idle);
    assert_eq!(api.start_count("todo-ext"), 0);

    // Showing a side view lazily starts the extension and requests the page once Started arrives.
    host.update(cx, |h, cx| h.set_visible(HashSet::from([PageKey::side("todo-ext", "todos")]), cx));
    cx.run_until_parked();
    assert_eq!(api.start_count("todo-ext"), 1);
    assert_eq!(host.read_with(cx, |h, _| h.state("todo-ext")), ExtState::Starting);
    assert_eq!(api.call_count(), 0);

    api.resolve_last_start(Ok(()));
    host.update(cx, |h, cx| h.on_event(ExtEvent::Started { ext: "todo-ext".into() }, cx));
    cx.run_until_parked();
    assert_eq!(host.read_with(cx, |h, _| h.state("todo-ext")), ExtState::Running);
    assert_eq!(api.call_count(), 1);

    api.resolve_call(0, Ok(list_page(None, "첫 항목")));
    cx.run_until_parked();
    let snap = host.read_with(cx, |h, _| h.page("todo-ext", "todos", ""));
    assert!(!snap.loading);
    assert!(matches!(&snap.page.as_ref().unwrap().body, Body::List { rows, .. } if rows[0].title == "첫 항목"));
}

#[gpui::test]
fn a_page_of_the_wrong_form_is_logged_once(cx: &mut TestAppContext) {
    let Harness { host, api, clock, .. } = setup(Some("/ws"), vec![todo_ext(true)], cx);
    host.update(cx, |h, cx| h.set_visible(HashSet::from([PageKey::side("todo-ext", "todos")]), cx));
    api.resolve_last_start(Ok(()));
    host.update(cx, |h, cx| h.on_event(ExtEvent::Started { ext: "todo-ext".into() }, cx));
    cx.run_until_parked();
    let wrong = json!({ "body": { "type": "list", "rows": [{ "id": "1", "title": "a", "tone": "loud" }] } });
    api.resolve_call(0, Ok(wrong.clone()));
    cx.run_until_parked();
    clock.advance(Duration::from_secs(1));
    let params = json!({ "view": "todos" });
    let refresh = ExtEvent::Request { id: 1, ext: "todo-ext".into(), method: "views.refresh".into(), params };
    host.update(cx, |h, cx| h.on_event(refresh, cx));
    cx.run_until_parked();
    api.resolve_call(1, Ok(wrong));
    cx.run_until_parked();
    host.read_with(cx, |host, _| {
        let error = host.page("todo-ext", "todos", "").error.unwrap();
        assert!(error.starts_with("The page isn't in the right format: ") && error.contains("loud"), "{error}");
        let logs = host.logs("todo-ext");
        assert_eq!(logs.len(), 1, "{logs:?}");
        assert_eq!(logs[0].text, format!("todos: {error}"));
    });
}

#[gpui::test]
fn refresh_throttling_dedupes_in_flight_and_defers_hidden_pages(cx: &mut TestAppContext) {
    let Harness { host, api, clock, .. } = setup(Some("/ws"), vec![todo_ext(true)], cx);
    let key = PageKey::side("todo-ext", "todos");
    host.update(cx, |h, cx| h.set_visible(HashSet::from([key.clone()]), cx));
    api.resolve_last_start(Ok(()));
    host.update(cx, |h, cx| h.on_event(ExtEvent::Started { ext: "todo-ext".into() }, cx));
    cx.run_until_parked();
    assert_eq!(api.call_count(), 1);

    // Three refreshes while call 0 is in flight coalesce into at most one waiting request.
    for id in 1..=3_u64 {
        host.update(cx, |h, cx| {
            h.on_event(
                ExtEvent::Request { id, ext: "todo-ext".into(), method: "views.refresh".into(), params: json!({ "view": "todos" }) },
                cx,
            );
        });
    }
    cx.run_until_parked();
    assert_eq!(api.call_count(), 1, "still only 1 in flight");

    // Resolve call 0 before 100 ms has elapsed: waiting request is throttled, not fired immediately.
    api.resolve_call(0, Ok(list_page(None, "버전 1")));
    cx.run_until_parked();
    assert_eq!(api.call_count(), 1, "must wait >= 100 ms before next refresh");
    // Old page stays visible.
    let snap = host.read_with(cx, |h, _| h.page("todo-ext", "todos", ""));
    assert!(matches!(&snap.page.as_ref().unwrap().body, Body::List { rows, .. } if rows[0].title == "버전 1"));

    // Advance clock past 100 ms and fire timer -> second call runs once (not three times).
    clock.advance(Duration::from_millis(120));
    cx.executor().advance_clock(Duration::from_millis(120));
    cx.run_until_parked();
    assert_eq!(api.call_count(), 2);

    // While call 1 is in flight, old page (version 1) remains visible.
    let snap = host.read_with(cx, |h, _| h.page("todo-ext", "todos", ""));
    assert!(snap.loading);
    assert!(matches!(&snap.page.as_ref().unwrap().body, Body::List { rows, .. } if rows[0].title == "버전 1"));

    api.resolve_call(1, Ok(list_page(None, "버전 2")));
    cx.run_until_parked();

    // Hide the view, trigger refresh -> marked stale only, no backend call.
    host.update(cx, |h, cx| h.set_visible(HashSet::new(), cx));
    clock.advance(Duration::from_millis(200));
    host.update(cx, |h, cx| {
        h.on_event(
            ExtEvent::Request { id: 4, ext: "todo-ext".into(), method: "views.refresh".into(), params: json!({ "view": "todos" }) },
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(api.call_count(), 2, "hidden page must not request now");

    // Show again -> stale page is now requested.
    host.update(cx, |h, cx| h.set_visible(HashSet::from([key]), cx));
    cx.run_until_parked();
    assert_eq!(api.call_count(), 3);
}

#[gpui::test]
fn folder_change_drops_side_pages_re_requests_visible_and_ignores_late_old_pages(cx: &mut TestAppContext) {
    let Harness { host, api, clock, .. } = setup(Some("/ws-a"), vec![todo_ext(true)], cx);
    let key = PageKey::side("todo-ext", "todos");
    host.update(cx, |h, cx| h.set_visible(HashSet::from([key]), cx));
    api.resolve_last_start(Ok(()));
    host.update(cx, |h, cx| h.on_event(ExtEvent::Started { ext: "todo-ext".into() }, cx));
    cx.run_until_parked();
    assert_eq!(api.call_count(), 1);

    // Switch folder while call 0 for /ws-a is still in flight.
    clock.advance(Duration::from_millis(200));
    host.update(cx, |h, cx| h.set_folder(Some("/ws-b".into()), cx));
    cx.run_until_parked();
    assert_eq!(*api.folders.borrow().last().unwrap(), Some("/ws-b".to_owned()));
    assert_eq!(api.call_count(), 2, "re-requested visible page for new folder");

    // Old folder's page arrives late -> must be dropped!
    api.resolve_call(0, Ok(list_page(None, "오래된 폴더")));
    cx.run_until_parked();
    assert!(host.read_with(cx, |h, _| h.page("todo-ext", "todos", "").page.is_none()));

    // New folder's page arrives -> stored.
    api.resolve_call(1, Ok(list_page(None, "새 폴더")));
    cx.run_until_parked();
    let snap = host.read_with(cx, |h, _| h.page("todo-ext", "todos", ""));
    assert!(matches!(&snap.page.as_ref().unwrap().body, Body::List { rows, .. } if rows[0].title == "새 폴더"));
}

#[gpui::test]
fn three_stops_within_five_minutes_block_auto_start_until_manual_restart(cx: &mut TestAppContext) {
    let Harness { host, api, clock, .. } = setup(Some("/ws"), vec![todo_ext(true)], cx);
    let key = PageKey::side("todo-ext", "todos");

    // 1st start -> stop
    host.update(cx, |h, cx| h.set_visible(HashSet::from([key.clone()]), cx));
    api.resolve_last_start(Ok(()));
    host.update(cx, |h, cx| h.on_event(ExtEvent::Started { ext: "todo-ext".into() }, cx));
    host.update(cx, |h, cx| h.on_event(ExtEvent::Stopped { ext: "todo-ext".into(), error: "boom 1".into() }, cx));
    cx.run_until_parked();
    assert_eq!(host.read_with(cx, |h, _| h.state("todo-ext")), ExtState::Failed("boom 1".into()));
    assert!(!host.read_with(cx, |h, _| h.auto_start_blocked("todo-ext")));

    // 2nd trigger (hide & show) -> allowed since < 3 stops
    clock.advance(Duration::from_secs(30));
    host.update(cx, |h, cx| h.set_visible(HashSet::new(), cx));
    host.update(cx, |h, cx| h.set_visible(HashSet::from([key.clone()]), cx));
    cx.run_until_parked();
    assert_eq!(api.start_count("todo-ext"), 2);
    api.resolve_last_start(Ok(()));
    host.update(cx, |h, cx| h.on_event(ExtEvent::Started { ext: "todo-ext".into() }, cx));
    host.update(cx, |h, cx| h.on_event(ExtEvent::Stopped { ext: "todo-ext".into(), error: "boom 2".into() }, cx));
    assert!(!host.read_with(cx, |h, _| h.auto_start_blocked("todo-ext")));

    // 3rd trigger -> 3rd stop within 5 minutes blocks further auto-starts.
    clock.advance(Duration::from_secs(30));
    host.update(cx, |h, cx| h.set_visible(HashSet::new(), cx));
    host.update(cx, |h, cx| h.set_visible(HashSet::from([key.clone()]), cx));
    cx.run_until_parked();
    assert_eq!(api.start_count("todo-ext"), 3);
    api.resolve_last_start(Ok(()));
    host.update(cx, |h, cx| h.on_event(ExtEvent::Started { ext: "todo-ext".into() }, cx));
    host.update(cx, |h, cx| h.on_event(ExtEvent::Stopped { ext: "todo-ext".into(), error: "boom 3".into() }, cx));
    assert!(host.read_with(cx, |h, _| h.auto_start_blocked("todo-ext")));

    // Subsequent hide & show or command MUST NOT auto-start.
    host.update(cx, |h, cx| h.set_visible(HashSet::new(), cx));
    host.update(cx, |h, cx| h.set_visible(HashSet::from([key]), cx));
    let cmd_res = host.update(cx, |h, cx| h.run_command("todo-ext", "todos.refresh", Value::Null, false, cx));
    let out = Rc::new(RefCell::new(None));
    let out_c = out.clone();
    cx.spawn(async move |_| {
        *out_c.borrow_mut() = Some(cmd_res.await);
    })
    .detach();
    cx.run_until_parked();
    assert_eq!(api.start_count("todo-ext"), 3, "auto-start must be blocked");
    assert!(out.borrow().as_ref().unwrap().is_err());

    // Pressing "Restart" clears the block and starts again.
    host.update(cx, |h, cx| h.restart("todo-ext", cx));
    cx.run_until_parked();
    assert_eq!(api.start_count("todo-ext"), 4);
    assert!(!host.read_with(cx, |h, _| h.auto_start_blocked("todo-ext")));
}

#[gpui::test]
fn disabling_extension_stops_it_drops_pages_closes_tabs_and_falls_back_side_view(cx: &mut TestAppContext) {
    let Harness { frame, host, api, .. } = setup(Some("/ws"), vec![todo_ext(true)], cx);
    let side_view = SideView::Extension(ExtViewId::new("todo-ext", "todos"));

    frame.update(cx, |f, cx| f.reveal_side(side_view.clone(), cx));
    host.update(cx, |h, cx| h.set_visible(HashSet::from([PageKey::side("todo-ext", "todos")]), cx));
    api.resolve_last_start(Ok(()));
    host.update(cx, |h, cx| h.on_event(ExtEvent::Started { ext: "todo-ext".into() }, cx));
    cx.run_until_parked();
    api.resolve_call(0, Ok(list_page(None, "할 일")));
    cx.run_until_parked();

    // Open a tab view from the extension.
    host.update(cx, |h, cx| {
        h.on_event(
            ExtEvent::Request {
                id: 10,
                ext: "todo-ext".into(),
                method: "views.open".into(),
                params: json!({ "view": "detail", "key": "k1", "title": "1번" }),
            },
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(frame.read_with(cx, |f, _| f.side.clone()), Some(side_view));
    assert_eq!(frame.read_with(cx, |f, cx| f.code.read(cx).docs().len()), 1);

    // Disable the extension -> stopped, page dropped, side view falls back to Files, tab closed.
    host.update(cx, |h, cx| h.sync_installed(&[todo_ext(false)], true, cx));
    cx.run_until_parked();
    assert_eq!(*api.stops.borrow(), vec!["todo-ext"]);
    assert!(host.read_with(cx, |h, _| h.page("todo-ext", "todos", "").page.is_none()));
    assert_eq!(frame.read_with(cx, |f, _| f.side.clone()), Some(SideView::Files));
    assert!(frame.read_with(cx, |f, cx| f.code.read(cx).docs().is_empty()));
}

#[gpui::test]
fn requests_are_each_answered_once_and_foreign_views_and_bad_paths_refused(cx: &mut TestAppContext) {
    let folder = TempFolder::new("ext-host-req", &[("ok.rs", "fn ok() {}\n")]);
    let Harness { frame, host, api, clock, events } = setup(Some(folder.path()), vec![todo_ext(true), other_ext()], cx);
    host.update(cx, |h, cx| {
        h.on_event(ExtEvent::Started { ext: "todo-ext".into() }, cx);
        h.on_event(ExtEvent::Started { ext: "other-ext".into() }, cx);
    });

    // 1. Foreign view refused (both refresh and open) + side view refused for views.open.
    host.update(cx, |h, cx| {
        h.on_event(
            ExtEvent::Request {
                id: 1,
                ext: "todo-ext".into(),
                method: "views.open".into(),
                params: json!({ "view": "panel", "key": "a" }),
            },
            cx,
        );
        h.on_event(
            ExtEvent::Request {
                id: 2,
                ext: "todo-ext".into(),
                method: "views.open".into(),
                params: json!({ "view": "todos", "key": "a" }),
            },
            cx,
        );
        h.on_event(
            ExtEvent::Request {
                id: 3,
                ext: "todo-ext".into(),
                method: "views.refresh".into(),
                params: json!({ "view": "panel" }),
            },
            cx,
        );
    });
    assert!(api.reply_for(1).unwrap().is_err());
    assert!(api.reply_for(2).unwrap().is_err());
    assert!(api.reply_for(3).unwrap().is_err());

    // 2. Toast prefixed by extension name, max 3 in 10 s.
    for id in 10..=13_u64 {
        host.update(cx, |h, cx| {
            h.on_event(
                ExtEvent::Request {
                    id,
                    ext: "todo-ext".into(),
                    method: "ui.toast".into(),
                    params: json!({ "text": format!("알림 {id}"), "tone": "warn" }),
                },
                cx,
            );
        });
    }
    assert!(api.reply_for(10).unwrap().is_ok());
    assert!(api.reply_for(12).unwrap().is_ok());
    assert!(api.reply_for(13).unwrap().is_ok(), "a toast too many is left out without failing the command");
    host.read_with(cx, |host, _| {
        let logs = host.logs("todo-ext");
        assert!(logs.last().unwrap().text.starts_with("Didn't show a notification because"), "{logs:?}");
    });
    assert!(events.borrow().iter().any(|ev| matches!(ev, ExtHostEvent::Toast { text, tone: Tone::Warn, .. } if text == "TODO 모아보기: 알림 10")));
    clock.advance(Duration::from_secs(11));
    host.update(cx, |h, cx| {
        h.on_event(
            ExtEvent::Request { id: 14, ext: "todo-ext".into(), method: "ui.toast".into(), params: json!({ "text": "다시" }) },
            cx,
        );
    });
    assert!(api.reply_for(14).unwrap().is_ok());

    // 3. Dialog queue: 1 active + 5 waiting; 7th fails immediately; stopping ext closes & fails its dialogs.
    for id in 20..=26_u64 {
        host.update(cx, |h, cx| {
            h.on_event(
                ExtEvent::Request {
                    id,
                    ext: "todo-ext".into(),
                    method: "ui.confirm".into(),
                    params: json!({ "title": format!("확인 {id}") }),
                },
                cx,
            );
        });
    }
    assert!(api.reply_for(20).is_none(), "active dialog waits for user");
    assert!(api.reply_for(25).is_none(), "5th waiting dialog queued");
    assert!(api.reply_for(26).unwrap().is_err(), "6th waiting exceeds limit");

    // Answer active dialog twice -> only replied once, and dialog 21 becomes active.
    host.update(cx, |h, cx| {
        h.answer_dialog(20, Ok(Value::Bool(true)), cx);
        h.answer_dialog(20, Ok(Value::Bool(false)), cx);
    });
    assert_eq!(api.reply_for(20), Some(Ok(Value::Bool(true))));

    // Stop extension -> closes active (21) and rejects remaining queued (22..=25).
    host.update(cx, |h, cx| h.on_event(ExtEvent::Stopped { ext: "todo-ext".into(), error: "stop".into() }, cx));
    for id in 21..=25_u64 {
        assert!(api.reply_for(id).unwrap().is_err(), "dialog {id} must be rejected on stop");
    }

    // 4. editor.open validates path inside open folder and rejects traversal/missing; unknown method -> Err.
    host.update(cx, |h, cx| {
        h.on_event(
            ExtEvent::Request {
                id: 30,
                ext: "other-ext".into(),
                method: "editor.open".into(),
                params: json!({ "path": "ok.rs", "line": 1 }),
            },
            cx,
        );
        h.on_event(
            ExtEvent::Request {
                id: 31,
                ext: "other-ext".into(),
                method: "editor.open".into(),
                params: json!({ "path": "../secret.txt" }),
            },
            cx,
        );
        h.on_event(
            ExtEvent::Request {
                id: 32,
                ext: "other-ext".into(),
                method: "no.such.method".into(),
                params: json!({}),
            },
            cx,
        );
    });
    cx.run_until_parked();
    assert!(api.reply_for(30).unwrap().is_ok());
    assert!(api.reply_for(31).unwrap().is_err());
    assert!(api.reply_for(32).unwrap().is_err());
    assert_eq!(frame.read_with(cx, |f, cx| f.code.read(cx).front().cloned()), Some(Doc::file("ok.rs")));

    // Every single request id was answered strictly once.
    let counts = api.reply_counts();
    for id in [1, 2, 3, 10, 11, 12, 13, 14, 20, 21, 22, 23, 24, 25, 26, 30, 31, 32] {
        assert_eq!(counts.get(&id), Some(&1), "request {id} must be answered once");
    }
}

#[gpui::test]
fn tab_identity_title_precedence_and_commands_in_palette(cx: &mut TestAppContext) {
    let Harness { frame, host, api, .. } = setup(Some("/ws"), vec![todo_ext(true)], cx);

    // Tab identity: same key reuses the same tab; different key opens another tab.
    host.update(cx, |h, cx| {
        h.open_own_view("todo-ext", OpenView { view: "detail".into(), key: "a".into(), title: Some("초기 제목".into()), params: json!({"n": 1}) }, cx).unwrap();
        h.open_own_view("todo-ext", OpenView { view: "detail".into(), key: "b".into(), title: None, params: Value::Null }, cx).unwrap();
        h.open_own_view("todo-ext", OpenView { view: "detail".into(), key: "a".into(), title: None, params: json!({"n": 1}) }, cx).unwrap();
    });
    cx.run_until_parked();
    let docs: Vec<Doc> = frame.read_with(cx, |f, cx| f.code.read(cx).docs().iter().map(|o| o.doc.clone()).collect());
    assert_eq!(docs, [Doc::ext_view("todo-ext", "detail", "a"), Doc::ext_view("todo-ext", "detail", "b")]);
    assert_eq!(frame.read_with(cx, |f, cx| f.code.read(cx).front().cloned()), Some(Doc::ext_view("todo-ext", "detail", "a")));
    // Title fallback: open_title -> ViewSpec.title; Page.title wins once loaded.
    assert_eq!(host.read_with(cx, |h, _| h.tab_title("todo-ext", "detail", "a")), "초기 제목");
    assert_eq!(host.read_with(cx, |h, _| h.tab_title("todo-ext", "detail", "b")), "상세");
    assert!(docs[0].is_virtual());
    assert!(!docs[0].is_file());
    assert!(matches!(docs[0].kind, DocKind::ExtView { .. }));

    // Page.title overrides open_title once loaded.
    host.update(cx, |h, cx| h.set_visible(HashSet::from([PageKey::tab("todo-ext", "detail", "a")]), cx));
    api.resolve_last_start(Ok(()));
    host.update(cx, |h, cx| h.on_event(ExtEvent::Started { ext: "todo-ext".into() }, cx));
    cx.run_until_parked();
    api.resolve_call(0, Ok(list_page(Some("페이지 제목"), "x")));
    cx.run_until_parked();
    assert_eq!(host.read_with(cx, |h, _| h.tab_title("todo-ext", "detail", "a")), "페이지 제목");

    // Commands in palette: includes enabled ext command under extension's name, ignores stale recent ids.
    cx.update(|cx| {
        Prefs::set(commands::RECENT, json!(["ext:gone/old-cmd", "ext:todo-ext/todos.refresh"]), cx);
        let found = commands::find(&frame, "TODO", cx);
        let (cmd, _) = found.iter().find(|(c, _)| c.id == "ext:todo-ext/todos.refresh").expect("ext command in palette");
        assert_eq!(cmd.category.as_ref(), "TODO 모아보기");
        assert_eq!(cmd.title, "TODO 새로고침");
    });

    // Logs capped at MAX_LOGS (200).
    host.update(cx, |h, cx| {
        for i in 0..(MAX_LOGS + 25) {
            h.on_event(ExtEvent::Log { ext: "todo-ext".into(), level: Level::Info, text: format!("line {i}") }, cx);
        }
    });
    let logs = host.read_with(cx, |h, _| h.logs("todo-ext"));
    assert_eq!(logs.len(), MAX_LOGS);
    assert_eq!(logs.last().unwrap().text, format!("line {}", MAX_LOGS + 24));
}

#[gpui::test]
fn a_tab_the_user_closes_is_told_once_to_an_extension_that_runs(cx: &mut TestAppContext) {
    use crate::panes::{Item, Zone};
    let h = setup(Some("/ws"), vec![todo_ext(true)], cx);
    h.frame.update(cx, |frame, cx| frame.store.update(cx, |store, _| store.state.workspaces.push("/other".into())));
    let open = |key: &str, cx: &mut TestAppContext| {
        let view = OpenView { view: "detail".into(), key: key.into(), title: None, params: json!({ "of": key }) };
        h.host.update(cx, |host, cx| host.open_own_view("todo-ext", view, cx).unwrap());
        cx.run_until_parked();
    };
    let tab = |key: &str| Doc::ext_view("todo-ext", "detail", key);
    let close = |key: &str, cx: &mut TestAppContext| {
        h.frame.update(cx, |frame, cx| frame.code.update(cx, |code, cx| code.close(&tab(key), cx)));
        cx.run_until_parked();
    };
    let told = || h.api.closed.take();

    open("early", cx);
    close("early", cx);
    assert!(told().is_empty(), "it doesn't run");

    for key in ["a", "b", "c", "d"] {
        open(key, cx);
    }
    let a = PageKey::tab("todo-ext", "detail", "a");
    h.host.update(cx, |host, cx| host.set_visible([a.clone()].into(), cx));
    started(&h, cx);
    h.api.resolve_call(0, Ok(json!({ "body": { "type": "code", "id": "q", "text": "" } })));
    cx.run_until_parked();
    h.host.update(cx, |host, _| host.set_value(&a, "q", "select 1".into()));

    // Another place for the tab, and the same one in another folder.
    h.frame.update(cx, |frame, cx| {
        frame.set_wide(true, cx);
        frame.set_pane_size(gpui::size(gpui::px(1200.), gpui::px(800.)), cx);
        let group = frame.layout().unwrap().group_of(&Item::Doc(tab("a"))).unwrap();
        assert!(frame.split_item(group, &Item::Doc(tab("a")), Zone::Right, cx));
        assert_ne!(frame.layout().unwrap().group_of(&Item::Doc(tab("a"))), Some(group));
        assert!(frame.drop_tab(&Item::Doc(tab("a")), group, Zone::Center, cx));
    });
    cx.run_until_parked();
    h.frame.update(cx, |frame, cx| frame.select_folder("/other".into(), cx));
    cx.run_until_parked();
    open("a", cx);
    assert!(told().is_empty());
    close("a", cx);
    assert!(told().is_empty(), "it is still open in the first folder");
    h.clock.advance(REFRESH_MIN_GAP);
    h.frame.update(cx, |frame, cx| frame.select_folder("/ws".into(), cx));
    cx.run_until_parked();
    let page = json!({ "body": { "type": "code", "id": "q", "text": "" } });
    let call = h.api.call_count() - 1;
    h.api.resolve_call(call, Ok(page));
    cx.run_until_parked();
    h.host.update(cx, |host, _| host.set_value(&a, "q", "select 2".into()));

    close("a", cx);
    let closed = |key: &str, values: Value| ("todo-ext".to_owned(), json!({ "view": "detail", "key": key, "params": { "of": key }, "values": values }));
    assert_eq!(told(), [closed("a", json!({ "q": "select 2" }))]);
    assert!(h.host.read_with(cx, |host, _| host.page("todo-ext", "detail", "a").page.is_none()));
    close("a", cx);
    assert!(told().is_empty());

    // Several at once.
    h.frame.update(cx, |frame, cx| frame.close_docs_now("/ws", None, &[tab("b"), tab("c")], None, cx));
    cx.run_until_parked();
    assert_eq!(told(), [closed("b", json!({})), closed("c", json!({}))]);

    // One that goes with its extension wasn't closed by the user.
    save(&h, todo_ext(false), cx);
    assert!(h.frame.read_with(cx, |frame, cx| frame.code.read(cx).docs().is_empty()));
    assert!(told().is_empty());
}

#[gpui::test]
fn an_update_keeps_tabs_and_an_extension_cannot_open_dialogs_without_end(cx: &mut TestAppContext) {
    let h = setup(Some("/ws"), vec![todo_ext(true)], cx);
    let key = PageKey::tab("todo-ext", "detail", "k");
    h.host.update(cx, |host, cx| {
        host.restore_tab_meta("todo-ext", "detail", "k", Some("하나".into()), json!({ "id": 1 }));
        host.set_visible([key.clone()].into(), cx);
        let mut newer = todo_ext(true);
        newer.manifest.version = "9.0.0".into();
        host.sync_installed(&[newer], true, cx);
        assert_eq!(host.tab_saved_meta("todo-ext", "detail", "k"), Some((Some("하나".into()), json!({ "id": 1 }))));
    });
    cx.run_until_parked();
    assert!(!h.events.borrow().iter().any(|event| matches!(event, ExtHostEvent::Removed { .. })));

    h.host.update(cx, |host, cx| {
        for id in 0..(MAX_OPENS as u64 + 3) {
            host.on_event(
                ExtEvent::Request { id: 1000 + id, ext: "todo-ext".into(), method: "ui.confirm".into(), params: json!({ "title": "?" }) },
                cx,
            );
            host.answer_dialog(1000 + id, Ok(json!(false)), cx);
        }
    });
    assert_eq!(h.api.reply_for(1000), Some(Ok(json!(false))));
    assert!(matches!(h.api.reply_for(1000 + MAX_OPENS as u64), Some(Err(_))));
}

/// The extension as its author has it after the save number `at`.
fn dev_ext(at: u64) -> InstalledExtension {
    InstalledExtension { installed_at: at, source: "dev:/made/todo".into(), ..todo_ext(true) }
}

fn started(h: &Harness, cx: &mut TestAppContext) {
    h.api.resolve_last_start(Ok(()));
    h.host.update(cx, |host, cx| host.on_event(ExtEvent::Started { ext: "todo-ext".into() }, cx));
    cx.run_until_parked();
}

fn stopped(h: &Harness, error: &str, cx: &mut TestAppContext) {
    h.host.update(cx, |host, cx| host.on_event(ExtEvent::Stopped { ext: "todo-ext".into(), error: error.into() }, cx));
    cx.run_until_parked();
}

fn save(h: &Harness, one: InstalledExtension, cx: &mut TestAppContext) {
    h.host.update(cx, |host, cx| host.sync_installed(&[one], true, cx));
    cx.run_until_parked();
}

/// The first row of the side view, and whether an error is shown instead of or above it.
fn side(h: &Harness, cx: &mut TestAppContext) -> (Option<String>, bool) {
    h.host.read_with(cx, |host, _| {
        let page = host.page("todo-ext", "todos", "");
        let row = page.page.as_ref().and_then(|page| match &page.body {
            Body::List { rows, .. } => rows.first().map(|row| row.title.clone()),
            _ => None,
        });
        (row, page.error.is_some() || matches!(host.state("todo-ext"), ExtState::Failed(_)))
    })
}

#[gpui::test]
fn a_saved_extension_restarts_with_its_old_page_until_the_new_one_is_there(cx: &mut TestAppContext) {
    let h = setup(Some("/ws"), vec![dev_ext(1)], cx);
    let view = SideView::Extension(ExtViewId::new("todo-ext", "todos"));
    h.frame.update(cx, |frame, cx| frame.reveal_side(view.clone(), cx));
    h.host.update(cx, |host, cx| {
        host.set_visible([PageKey::side("todo-ext", "todos")].into(), cx);
        host.open_own_view("todo-ext", OpenView { view: "detail".into(), key: "k".into(), title: None, params: Value::Null }, cx).unwrap();
    });
    started(&h, cx);
    h.api.resolve_call(0, Ok(list_page(None, "예전")));
    cx.run_until_parked();
    let docs = h.frame.read_with(cx, |frame, cx| frame.code.read(cx).docs().len());

    save(&h, dev_ext(2), cx);
    assert_eq!((h.api.start_count("todo-ext"), h.api.stops.borrow().len()), (2, 1));
    assert_eq!(side(&h, cx), (Some("예전".into()), false), "while it starts");
    // The answer to the run before comes late.
    h.api.starts.borrow()[0].3.give(Err("The extension stopped.".into()));
    cx.run_until_parked();
    assert_eq!(side(&h, cx), (Some("예전".into()), false));
    started(&h, cx);
    assert_eq!(side(&h, cx), (Some("예전".into()), false), "while the page is asked for");
    h.api.resolve_call(1, Ok(list_page(None, "새것")));
    cx.run_until_parked();
    assert_eq!(side(&h, cx), (Some("새것".into()), false));
    assert_eq!(h.frame.read_with(cx, |frame, _| frame.side.clone()), Some(view.clone()));
    assert_eq!(h.frame.read_with(cx, |frame, cx| frame.code.read(cx).docs().len()), docs);

    // Saved again before the last start was over: its answer counts for nothing.
    save(&h, dev_ext(3), cx);
    save(&h, dev_ext(4), cx);
    h.api.starts.borrow()[2].3.give(Err("The extension stopped.".into()));
    cx.run_until_parked();
    assert_eq!(h.host.read_with(cx, |host, _| host.state("todo-ext")), ExtState::Starting);
    started(&h, cx);

    // A mistake in the manifest leaves everything as it is, and the next save goes on.
    let starts = h.api.start_count("todo-ext");
    let mut wrong = dev_ext(5);
    wrong.manifest.contributes.insert("views".into(), json!("x"));
    save(&h, wrong, cx);
    assert!(h.host.read_with(cx, |host, _| host.manifest_error("todo-ext").is_some() && host.state("todo-ext") == ExtState::Running));
    assert_eq!(h.frame.read_with(cx, |frame, _| frame.side.clone()), Some(view));
    save(&h, dev_ext(6), cx);
    assert_eq!(h.api.start_count("todo-ext"), starts + 1);
    assert!(h.host.read_with(cx, |host, _| host.manifest_error("todo-ext").is_none()));
    assert!(!h.events.borrow().iter().any(|event| matches!(event, ExtHostEvent::Removed { .. })));

    let logs = h.host.read_with(cx, |host, _| host.logs("todo-ext"));
    assert_eq!(logs.iter().filter(|entry| entry.divider && entry.text == RELOAD_LOG_MARKER).count(), 4);
    assert_eq!(logs.len(), 4, "a reload is no error");
}

#[gpui::test]
fn saves_do_not_count_as_stops_and_a_fix_starts_a_blocked_extension(cx: &mut TestAppContext) {
    let h = setup(Some("/ws"), vec![dev_ext(1)], cx);
    h.host.update(cx, |host, cx| host.set_visible([PageKey::side("todo-ext", "todos")].into(), cx));
    for at in 2..7 {
        started(&h, cx);
        stopped(&h, "boom", cx);
        assert!(side(&h, cx).1, "a script error is shown");
        assert!(!h.host.read_with(cx, |host, _| host.auto_start_blocked("todo-ext")));
        save(&h, dev_ext(at), cx);
    }

    for _ in 0..MAX_CRASHES {
        stopped(&h, "boom", cx);
    }
    assert!(h.host.read_with(cx, |host, _| host.auto_start_blocked("todo-ext")));
    // Also when it isn't on screen.
    h.host.update(cx, |host, cx| host.set_visible(HashSet::new(), cx));
    let starts = h.api.start_count("todo-ext");
    save(&h, dev_ext(9), cx);
    assert_eq!(h.api.start_count("todo-ext"), starts + 1);
    assert!(!h.host.read_with(cx, |host, _| host.auto_start_blocked("todo-ext")));
    started(&h, cx);
    assert_eq!(h.host.read_with(cx, |host, _| host.state("todo-ext")), ExtState::Running);

    // One from the registry still waits until it is needed.
    h.host.update(cx, |host, cx| host.sync_installed(&[InstalledExtension { installed_at: 10, ..todo_ext(true) }], true, cx));
    cx.run_until_parked();
    assert_eq!(h.api.start_count("todo-ext"), starts + 1);
}

#[gpui::test]
fn logs_keep_their_lines_and_a_failed_start_is_logged_once(cx: &mut TestAppContext) {
    let h = setup(Some("/ws"), vec![dev_ext(1)], cx);
    let log = |text: &str, cx: &mut TestAppContext| {
        let text = text.to_owned();
        h.host.update(cx, |host, cx| host.on_event(ExtEvent::Log { ext: "todo-ext".into(), level: Level::Error, text }, cx));
    };
    log("Error: x\r\n    at a (main.js:1:2)\n    at b (main.js:3:4)", cx);
    log(&"가".repeat(MAX_LOG_CHARS + 5), cx);
    let logs = h.host.read_with(cx, |host, _| host.logs("todo-ext"));
    assert_eq!(logs[0].text, "Error: x\n    at a (main.js:1:2)\n    at b (main.js:3:4)");
    assert_eq!(logs[1].text.chars().count(), MAX_LOG_CHARS + 1, "cut, with a mark");
    assert!(logs[0].seq < logs[1].seq);
    let time: Vec<_> = logs[0].time.split(':').collect();
    assert!(time.len() == 3 && time.iter().all(|part| part.len() == 2 && part.parse::<u32>().is_ok()), "{time:?}");

    h.host.update(cx, |host, cx| host.clear_logs("todo-ext", cx));
    h.host.update(cx, |host, cx| host.set_visible([PageKey::side("todo-ext", "todos")].into(), cx));
    // The helper tells it as the answer and as an event, in this order or the other.
    h.api.resolve_last_start(Err("SyntaxError".into()));
    cx.run_until_parked();
    stopped(&h, "SyntaxError", cx);
    let texts = |cx: &mut TestAppContext| h.host.read_with(cx, |host, _| host.logs("todo-ext").into_iter().map(|entry| entry.text).collect::<Vec<_>>());
    assert_eq!(texts(cx), ["SyntaxError"]);
    h.host.update(cx, |host, cx| host.restart("todo-ext", cx));
    stopped(&h, "SyntaxError", cx);
    h.api.resolve_last_start(Err("SyntaxError".into()));
    cx.run_until_parked();
    assert_eq!(texts(cx), ["SyntaxError", "SyntaxError"]);
    // One that the helper logged with its place isn't told again.
    h.host.update(cx, |host, cx| host.restart("todo-ext", cx));
    log("SyntaxError\n    at main.js:1:2\n", cx);
    stopped(&h, "SyntaxError", cx);
    assert_eq!(texts(cx).last().unwrap(), "SyntaxError\n    at main.js:1:2");
}

/// The dev extension requesting everything of Git and history, with this granted.
fn granted_ext(at: u64, granted: Value) -> InstalledExtension {
    let mut one = dev_ext(at);
    one.manifest.contributes["code"]["permissions"] = json!({ "git.read": true, "history.read": true });
    one.granted = granted.as_object().unwrap().clone();
    one
}

#[gpui::test]
fn a_changed_grant_restarts_what_runs_and_is_no_reload(cx: &mut TestAppContext) {
    let git = json!({ "git.read": true });
    let h = setup(Some("/ws"), vec![granted_ext(1, json!({}))], cx);
    save(&h, granted_ext(1, git.clone()), cx);
    assert_eq!(h.api.start_count("todo-ext"), 0, "an idle one stays so");

    h.host.update(cx, |host, cx| host.set_visible([PageKey::side("todo-ext", "todos")].into(), cx));
    started(&h, cx);
    h.api.resolve_call(0, Ok(list_page(None, "예전")));
    cx.run_until_parked();
    // Something it doesn't request changes nothing.
    save(&h, granted_ext(1, json!({ "git.read": true, "editor.active": true })), cx);
    assert_eq!((h.api.start_count("todo-ext"), h.api.stops.borrow().len()), (1, 0));
    save(&h, granted_ext(1, json!({})), cx);
    assert_eq!((h.api.start_count("todo-ext"), h.api.stops.borrow().len()), (2, 1));
    assert_eq!(side(&h, cx), (Some("예전".into()), false), "its page stays");
    started(&h, cx);
    // Also one that isn't on screen, and one from the registry.
    h.host.update(cx, |host, cx| host.set_visible(HashSet::new(), cx));
    save(&h, granted_ext(1, git.clone()), cx);
    assert_eq!((h.api.start_count("todo-ext"), h.api.stops.borrow().len()), (3, 2));
    assert!(h.host.read_with(cx, |host, _| host.logs("todo-ext").is_empty()));
    started(&h, cx);

    // One that has failed waits until it is needed, and one that is off stays off.
    stopped(&h, "boom", cx);
    save(&h, granted_ext(1, json!({})), cx);
    save(&h, InstalledExtension { enabled: false, ..granted_ext(1, git.clone()) }, cx);
    assert_eq!(h.api.start_count("todo-ext"), 3);
    assert!(!h.host.read_with(cx, |host, _| host.logs("todo-ext").iter().any(|entry| entry.divider)));
    save(&h, granted_ext(2, git.clone()), cx);
    save(&h, granted_ext(3, git), cx);
    assert!(h.host.read_with(cx, |host, _| host.logs("todo-ext").iter().any(|entry| entry.divider)), "a save is a reload");
}

#[gpui::test]
fn the_file_in_front_is_answered_and_changes_are_told_to_running_extensions(cx: &mut TestAppContext) {
    let h = setup(Some("/ws"), vec![todo_ext(true)], cx);
    let code = h.frame.read_with(cx, |frame, _| frame.code.clone());
    let show = |doc: Doc, cx: &mut TestAppContext| {
        code.update(cx, |code, cx| code.open(doc, None, cx));
        cx.run_until_parked();
    };
    let id = Cell::new(0);
    let active = |cx: &mut TestAppContext| {
        id.set(id.get() + 1);
        let request = ExtEvent::Request { id: id.get(), ext: "todo-ext".into(), method: "editor.active".into(), params: json!({}) };
        h.host.update(cx, |host, cx| host.on_event(request, cx));
        h.api.reply_for(id.get()).unwrap().unwrap()
    };
    let told = || std::mem::take(&mut *h.api.events.borrow_mut());
    assert_eq!(active(cx), Value::Null);
    show(Doc::file("src/a.rs"), cx);
    h.frame.update(cx, |frame, cx| frame.disk_changed(cx));
    cx.run_until_parked();
    assert!(told().is_empty(), "nothing runs");
    let a = json!({ "path": "src/a.rs", "language": "rust" });
    assert_eq!(active(cx), a);

    h.host.update(cx, |host, cx| host.set_visible([PageKey::side("todo-ext", "todos")].into(), cx));
    started(&h, cx);
    show(Doc::file("notes"), cx);
    let notes = json!({ "path": "notes", "language": null });
    assert_eq!(told(), [("editor.changed".to_owned(), notes.clone())]);
    assert_eq!(active(cx), notes);
    show(Doc::file("notes"), cx);
    assert!(told().is_empty(), "the same one");
    // The page of an extension is no file, the changes of one are.
    show(Doc::extension("todo-ext"), cx);
    assert_eq!((told(), active(cx)), (vec![("editor.changed".to_owned(), Value::Null)], Value::Null));
    show(Doc::diff("src/a.rs", false), cx);
    assert_eq!((told(), active(cx)), (vec![("editor.changed".to_owned(), a.clone())], a));
    code.update(cx, |code, cx| {
        let docs: Vec<_> = code.docs().iter().map(|open| open.doc.clone()).collect();
        code.close_now_many("/ws", &docs, None, cx);
    });
    cx.run_until_parked();
    assert_eq!((told(), active(cx)), (vec![("editor.changed".to_owned(), Value::Null)], Value::Null));

    h.frame.update(cx, |frame, cx| frame.disk_changed(cx));
    code.update(cx, |code, cx| code.disk_changed("/other", cx));
    cx.run_until_parked();
    assert_eq!(told(), [("files.changed".to_owned(), Value::Null)], "only of the open folder");
}

#[gpui::test]
fn typed_values_stay_until_the_extension_sends_others_and_go_with_commands(cx: &mut TestAppContext) {
    let clock = FakeClock::new();
    let (part, api) = running_part("", cx);
    let Part { host, key, .. } = part;
    host.update(cx, |host, _| host.set_clock(clock.clock()));
    let form = |version: i32, url: &str, methods: &[&str]| {
        let options: Vec<_> = methods.iter().map(|value| json!({ "value": value })).collect();
        json!({ "version": version, "body": { "type": "form", "fields": [
            { "type": "text", "id": "url", "value": url },
            { "type": "select", "id": "method", "value": "GET", "options": options },
        ] } })
    };
    let mut call = 0;
    let send = |call: &mut usize, page: Value, cx: &mut TestAppContext| {
        if *call > 0 {
            clock.advance(Duration::from_secs(60));
            host.update(cx, |host, cx| host.retry_page("todo-ext", "todos", "", cx));
            cx.run_until_parked();
        }
        api.resolve_call(*call, Ok(page));
        *call += 1;
        cx.run_until_parked();
        host.read_with(cx, |host, _| ["url", "method"].map(|id| host.value(&key, id).unwrap().as_str().unwrap().to_owned()))
    };
    let kind = |values: [&str; 2], cx: &mut TestAppContext| {
        host.update(cx, |host, _| {
            host.set_value(&key, "url", values[0].into());
            host.set_value(&key, "method", values[1].into());
            host.set_value(&key, "other", 1.into());
        });
    };

    assert_eq!(send(&mut call, form(1, "a", &["GET", "PUT"]), cx), ["a", "GET"]);
    kind(["typed", "PUT"], cx);
    assert_eq!(send(&mut call, form(1, "a", &["GET", "PUT"]), cx), ["typed", "PUT"]);
    assert_eq!(send(&mut call, form(1, "a", &["GET"]), cx), ["typed", "GET"], "what was chosen is gone");
    assert_eq!(send(&mut call, form(1, "b", &["GET"]), cx), ["b", "GET"]);
    kind(["typed", "GET"], cx);
    assert_eq!(send(&mut call, form(2, "b", &["GET"]), cx), ["b", "GET"], "another version");

    kind(["typed", "GET"], cx);
    clock.advance(Duration::from_secs(60));
    host.update(cx, |host, cx| host.retry_page("todo-ext", "todos", "", cx));
    cx.run_until_parked();
    api.resolve_call(5, Ok(json!({ "body": { "type": "loading" } })));
    cx.run_until_parked();
    assert_eq!(host.read_with(cx, |host, _| host.value(&key, "url").cloned()), None);
    call = 6;
    assert_eq!(send(&mut call, form(2, "b", &["GET"]), cx), ["typed", "GET"], "back from behind a loading page");

    let invoke = Invoke { command: "send".into(), args: json!(1) };
    host.update(cx, |host, cx| {
        host.run_in_page(&key, "button:0", &invoke, cx);
        host.run_in_page(&key, "button:0", &invoke, cx);
        assert!(host.runs_in_page(&key, "button:0") && !host.runs_in_page(&key, "button:1"));
    });
    cx.run_until_parked();
    let values = json!({ "url": "typed", "method": "GET" });
    // A second click while it runs does nothing.
    assert_eq!(api.commands(), [("send".into(), json!(1), values)]);
    api.resolve_call(7, Ok(json!(null)));
    cx.run_until_parked();
    assert!(!host.read_with(cx, |host, _| host.runs_in_page(&key, "button:0")));
}

fn ask(h: &Harness, id: u64, ext: &str, ask: Ask, cx: &mut TestAppContext) {
    h.host.update(cx, |host, cx| host.on_event(ExtEvent::Ask { id, ext: ext.into(), ask }, cx));
    cx.run_until_parked();
}

fn origin(address: &str) -> Ask {
    Ask::Origin { origin: address.into(), private: false }
}

fn confirm(h: &Harness, id: u64, cx: &mut TestAppContext) {
    let params = json!({ "title": "?" });
    h.host.update(cx, |host, cx| {
        host.on_event(ExtEvent::Request { id, ext: "todo-ext".into(), method: "ui.confirm".into(), params }, cx);
    });
}

/// The dialogs that were shown, and those closed again from outside.
fn dialogs(h: &Harness) -> (Vec<u64>, Vec<u64>) {
    let events = h.events.borrow();
    let shown = events.iter().filter_map(|event| match event {
        ExtHostEvent::ShowDialog(req) => Some(req.request_id),
        _ => None,
    });
    let closed = events.iter().filter_map(|event| match event {
        ExtHostEvent::CloseDialog { request_id } => Some(*request_id),
        _ => None,
    });
    (shown.collect(), closed.collect())
}

/// `todo-ext` and `other-ext`, both running.
fn both_running(cx: &mut TestAppContext) -> Harness {
    let h = setup(Some("/ws"), vec![todo_ext(true), other_ext()], cx);
    for ext in ["todo-ext", "other-ext"] {
        h.host.update(cx, |host, cx| {
            host.restart(ext, cx);
            host.on_event(ExtEvent::Started { ext: ext.into() }, cx);
        });
    }
    cx.run_until_parked();
    h
}

#[gpui::test]
fn questions_wait_their_turn_and_are_each_answered_once(cx: &mut TestAppContext) {
    let h = both_running(cx);
    let secret = Ask::Secret { name: "token".into(), title: format!(" 토큰\n\u{202e}{}", "가".repeat(300)), origin: None };
    // More dialogs of the extension than may wait: the questions still get their turn.
    for id in 1..=(MAX_WAITING_DIALOGS as u64 + 2) {
        confirm(&h, id, cx);
    }
    assert!(matches!(h.api.reply_for(7), Some(Err(_))), "too many of its own");
    ask(&h, 20, "todo-ext", origin("https://a.b"), cx);
    ask(&h, 21, "todo-ext", secret, cx);
    ask(&h, 22, "other-ext", origin("https://c.d"), cx);
    assert!(h.api.answers().is_empty() && dialogs(&h).0 == [1]);
    h.host.update(cx, |host, cx| {
        for id in 1..=6 {
            host.answer_dialog(id, Ok(json!(true)), cx);
        }
        assert!(host.is_asking(20));
        host.answer_question(21, Answer::Once, cx);
        host.answer_question(20, Answer::Once, cx);
        // As the dialog does when it closes.
        host.answer_question(20, Answer::Deny, cx);
        host.answer_question(21, Answer::Secret(Secret("s".into())), cx);
        host.answer_question(21, Answer::Deny, cx);
        host.answer_question(22, Answer::Always, cx);
        assert!(!host.is_asking(22));
    });
    cx.run_until_parked();
    let answers = [(20, "Once".to_owned()), (21, "Secret s".into()), (22, "Always".into())];
    assert_eq!(h.api.answers(), answers);
    assert_eq!(dialogs(&h).0, [1, 2, 3, 4, 5, 6, 20, 21, 22]);
    let events = h.events.borrow();
    let title = events.iter().find_map(|event| match event {
        ExtHostEvent::ShowDialog(ExtDialogRequest { kind: ExtDialogKind::Secret { title, readable: false, .. }, .. }) => Some(title.clone()),
        _ => None,
    });
    let title = title.unwrap();
    assert!(title.starts_with("토큰 가") && title.ends_with('…') && title.chars().count() == 201, "{title}");
    let allowed = ExtHostEvent::OriginAllowed { ext: "other-ext".into(), origin: "https://c.d".into(), private: false };
    assert_eq!(events.iter().filter(|event| matches!(event, ExtHostEvent::OriginAllowed { .. })).collect::<Vec<_>>(), [&allowed]);
}

#[gpui::test]
fn questions_are_denied_when_the_extension_stops_or_asks_without_end(cx: &mut TestAppContext) {
    let h = both_running(cx);
    ask(&h, 1, "todo-ext", origin("https://a.b"), cx);
    ask(&h, 2, "other-ext", origin("https://a.b"), cx);
    ask(&h, 3, "todo-ext", origin("https://c.d"), cx);
    // It has nothing to do with the folder.
    h.host.update(cx, |host, cx| host.set_folder(None, cx));
    assert!(h.api.answers().is_empty());
    stopped(&h, "boom", cx);
    let deny = |id: u64| (id, "Deny".to_owned());
    assert_eq!(h.api.answers(), [deny(1), deny(3)]);
    assert_eq!(dialogs(&h), (vec![1, 2], vec![1]));
    // Too late, unknown, and not running.
    h.host.update(cx, |host, cx| host.answer_question(1, Answer::Always, cx));
    ask(&h, 4, "todo-ext", origin("https://a.b"), cx);
    ask(&h, 5, "nobody", origin("https://a.b"), cx);
    assert_eq!(h.api.answers()[2..], [deny(4), deny(5)]);
    // Restarting drops what the run before asked.
    h.host.update(cx, |host, cx| host.restart("other-ext", cx));
    assert_eq!(h.api.answers()[4..], [deny(2)]);

    // Every denied address may be followed by the next one, but not forever.
    for id in 0..=(MAX_OPENS as u64) {
        ask(&h, 100 + id, "other-ext", origin("https://a.b"), cx);
        h.host.update(cx, |host, cx| host.answer_question(100 + id, Answer::Once, cx));
    }
    assert_eq!(h.api.answers()[5 + MAX_OPENS..], [deny(100 + MAX_OPENS as u64)]);
    h.clock.advance(OPEN_WINDOW);
    ask(&h, 200, "other-ext", origin("https://a.b"), cx);
    assert!(h.host.read_with(cx, |host, _| host.is_asking(200)));
}

type KeyRead = Later<Result<Option<Vec<u8>>, String>>;
type KeyWrite = Later<Result<bool, String>>;

/// A key store whose answers are given by the test.
#[derive(Default)]
struct FakeKeys {
    reads: RefCell<Vec<KeyRead>>,
    writes: RefCell<Vec<(u8, KeyWrite)>>,
}

impl KeyStore for FakeKeys {
    fn read(&self, _: &gpui::App) -> Reply<Result<Option<Vec<u8>>, String>> {
        let later = Later::new();
        self.reads.borrow_mut().push(later.clone());
        Box::pin(later)
    }

    fn write(&self, key: &Key, _: &gpui::App) -> Reply<Result<bool, String>> {
        let later = Later::new();
        self.writes.borrow_mut().push((key.0[0], later.clone()));
        Box::pin(later)
    }
}

impl FakeKeys {
    fn give(&self, found: Result<Option<Vec<u8>>, String>, cx: &mut TestAppContext) {
        self.reads.borrow().last().unwrap().give(found);
        cx.run_until_parked();
    }

    fn count(&self) -> (usize, usize) {
        (self.reads.borrow().len(), self.writes.borrow().len())
    }
}

fn key(first: u8) -> Ask {
    Ask::Key { new: Key([first; 32]) }
}

#[gpui::test]
fn the_key_is_looked_up_once_and_only_written_where_there_is_none(cx: &mut TestAppContext) {
    let h = both_running(cx);
    let keys = Rc::new(FakeKeys::default());
    h.host.update(cx, |host, _| host.set_keys(keys.clone()));
    let answer = |id: u64, words: &str| (id, words.to_owned());

    // Found; all that asked meanwhile get it, except one that has stopped.
    ask(&h, 1, "todo-ext", key(1), cx);
    ask(&h, 2, "other-ext", key(2), cx);
    ask(&h, 3, "todo-ext", key(3), cx);
    stopped(&h, "boom", cx);
    assert_eq!(h.api.answers(), [answer(1, "Deny"), answer(3, "Deny")]);
    keys.give(Ok(Some(vec![9; 32])), cx);
    assert_eq!(h.api.answers()[2..], [answer(2, "Key 9")]);
    assert_eq!((keys.count(), dialogs(&h)), ((1, 0), (vec![], vec![])));

    // None: the first new one is saved, and is the key of both.
    ask(&h, 4, "other-ext", key(4), cx);
    ask(&h, 5, "other-ext", key(5), cx);
    keys.give(Ok(None), cx);
    assert!(h.api.answers().len() == 3 && keys.writes.borrow()[0].0 == 4, "not before it is saved");
    keys.writes.borrow()[0].1.give(Ok(true));
    cx.run_until_parked();
    assert_eq!(h.api.answers()[3..], [answer(4, "Key 4"), answer(5, "Key 4")]);
    assert_eq!(keys.count(), (2, 1));

    // Another Baton saved one in between.
    ask(&h, 6, "other-ext", key(6), cx);
    keys.give(Ok(None), cx);
    keys.writes.borrow()[1].1.give(Ok(false));
    cx.run_until_parked();
    keys.give(Ok(Some(vec![7; 32])), cx);
    assert_eq!(h.api.answers()[5..], [answer(6, "Key 7")]);

    // It couldn't be saved.
    ask(&h, 7, "other-ext", key(7), cx);
    keys.give(Ok(None), cx);
    keys.writes.borrow()[2].1.give(Err("locked".into()));
    cx.run_until_parked();
    // What is there and isn't a key stays, also when it can't be read.
    for (id, found) in [(8, Ok(Some(vec![1; 31]))), (9, Ok(Some(Vec::new()))), (10, Err("no key store".to_owned()))] {
        ask(&h, id, "other-ext", key(8), cx);
        keys.give(found, cx);
    }
    assert_eq!(h.api.answers()[6..], [answer(7, "Deny"), answer(8, "Deny"), answer(9, "Deny"), answer(10, "Deny")]);
    assert_eq!(keys.count().1, 3);
}

#[gpui::test]
fn tests_keep_the_key_in_memory(cx: &mut TestAppContext) {
    let h = both_running(cx);
    ask(&h, 1, "todo-ext", key(1), cx);
    ask(&h, 2, "todo-ext", key(2), cx);
    assert_eq!(h.api.answers(), [(1, "Key 1".to_owned()), (2, "Key 1".to_owned())]);
}

#[gpui::test]
fn only_an_address_that_is_forgotten_starts_the_extension_again(cx: &mut TestAppContext) {
    let h = setup(Some("/ws"), vec![granted_ext(1, json!({}))], cx);
    let with = |origins: &[(&str, bool)]| InstalledExtension {
        origins: origins.iter().map(|(origin, private)| ((*origin).to_owned(), *private)).collect(),
        ..granted_ext(1, json!({}))
    };
    let counts = |h: &Harness| (h.api.starts(), h.api.stops());
    let (a, b) = ("https://a.b", "https://c.d");
    save(&h, with(&[(a, false)]), cx);
    save(&h, with(&[]), cx);
    assert_eq!(counts(&h), (0, 0), "an idle one stays so");
    h.host.update(cx, |host, cx| host.restart("todo-ext", cx));
    started(&h, cx);
    save(&h, with(&[(a, false)]), cx);
    save(&h, with(&[(a, true), (b, false)]), cx);
    assert_eq!(counts(&h), (1, 0), "it knows of what was added");
    save(&h, with(&[(a, true)]), cx);
    assert_eq!(counts(&h), (2, 1));
    started(&h, cx);
    save(&h, with(&[(a, false)]), cx);
    assert_eq!(counts(&h), (3, 2), "no longer in the own network");
    started(&h, cx);
    // Also while its manifest can't be read.
    let mut broken = with(&[]);
    broken.manifest.contributes["code"] = json!({ "api": 1 });
    save(&h, broken, cx);
    assert_eq!(counts(&h), (4, 3));
}

fn servers(h: &Harness, ext: &str, ports: &[u16], cx: &mut TestAppContext) {
    h.host.update(cx, |host, cx| host.on_event(ExtEvent::Servers { ext: ext.into(), ports: ports.to_vec() }, cx));
}

fn open_url(h: &Harness, id: u64, url: &str, cx: &mut TestAppContext) {
    let request = ExtEvent::Request { id, ext: "todo-ext".into(), method: "ui.openUrl".into(), params: json!({ "url": url }) };
    h.host.update(cx, |host, cx| host.on_event(request, cx));
    cx.run_until_parked();
}

/// The address the dialog on top asks about.
fn asked_url(h: &Harness, id: u64, cx: &mut TestAppContext) -> String {
    assert!(h.host.read_with(cx, |host, _| host.is_asking(id)), "{id} isn't asked about");
    let events = h.events.borrow();
    let url = events.iter().find_map(|event| match event {
        ExtHostEvent::ShowDialog(ExtDialogRequest { request_id, kind: ExtDialogKind::OpenUrl { url }, .. }) if *request_id == id => {
            Some(url.clone())
        }
        _ => None,
    });
    url.unwrap()
}

fn answer(h: &Harness, id: u64, open: bool, cx: &mut TestAppContext) {
    h.host.update(cx, |host, cx| host.answer_dialog(id, Ok(json!(open)), cx));
    cx.run_until_parked();
}

#[gpui::test]
fn its_own_server_is_opened_at_once_and_any_other_address_is_asked_about(cx: &mut TestAppContext) {
    let h = both_running(cx);
    servers(&h, "todo-ext", &[3000, 4000], cx);
    servers(&h, "other-ext", &[5000], cx);
    for (id, url, opened) in [
        (1, "http://127.0.0.1:3000", "http://127.0.0.1:3000/"),
        (2, "HTTP://LOCALHOST:4000/a?b=c#d", "http://localhost:4000/a?b=c#d"),
    ] {
        open_url(&h, id, url, cx);
        assert_eq!(cx.opened_url().as_deref(), Some(opened));
        assert_eq!(h.api.reply_for(id), Some(Ok(json!(true))));
    }
    assert!(dialogs(&h).0.is_empty());

    // Another port, that of another extension, another scheme, another site: each time, also when asked before.
    let others = [
        "http://127.0.0.1:3001/",
        "http://localhost:5000/",
        "https://127.0.0.1:3000/",
        "http://127.0.0.1.example.com:3000/",
        "http://127.0.0.1/",
        "https://example.com/?q=%EB%82%B4%EC%9A%A9",
        "https://example.com/?q=%EB%82%B4%EC%9A%A9",
    ];
    for (id, url) in (10..).zip(others) {
        let before = cx.opened_url();
        open_url(&h, id, url, cx);
        assert_eq!(asked_url(&h, id, cx), url);
        assert_eq!((cx.opened_url(), h.api.reply_for(id)), (before.clone(), None), "{url}");
        answer(&h, id, false, cx);
        assert_eq!((cx.opened_url(), h.api.reply_for(id)), (before, Some(Ok(json!(false)))), "{url}");
    }

    // What is shown is what is opened, with the name as punycode.
    open_url(&h, 30, "https://bücher.example/a b", cx);
    let shown = asked_url(&h, 30, cx);
    assert_eq!(shown, "https://xn--bcher-kva.example/a%20b");
    answer(&h, 30, true, cx);
    // As the dialog does when it closes.
    answer(&h, 30, false, cx);
    assert_eq!((cx.opened_url(), h.api.reply_for(30)), (Some(shown), Some(Ok(json!(true)))));
    assert!(h.api.reply_counts().values().all(|count| *count == 1));
}

#[gpui::test]
fn addresses_that_are_not_opened_are_errors_and_openings_are_counted(cx: &mut TestAppContext) {
    let h = both_running(cx);
    servers(&h, "todo-ext", &[3000], cx);
    let long = format!("https://a.b/{}", "a".repeat(MAX_URL - "https://a.b/".len() + 1));
    let wrong = [
        "file:///etc/passwd",
        "javascript:alert(1)",
        "mailto:a@b.c",
        "http://user@127.0.0.1:3000/",
        "http://:secret@127.0.0.1:3000/",
        "https://user:secret@example.com/",
        "example.com",
        "",
        &long,
    ];
    for (id, url) in (1..).zip(wrong) {
        open_url(&h, id, url, cx);
        assert!(matches!(h.api.reply_for(id), Some(Err(_))), "{url}");
    }
    assert!(dialogs(&h).0.is_empty() && cx.opened_url().is_none());

    h.clock.advance(OPEN_WINDOW);
    for id in 100..100 + MAX_OPENS as u64 {
        open_url(&h, id, "http://127.0.0.1:3000/", cx);
        assert_eq!(h.api.reply_for(id), Some(Ok(json!(true))));
    }
    open_url(&h, 200, "http://127.0.0.1:3000/more", cx);
    assert!(matches!(h.api.reply_for(200), Some(Err(_))));
    confirm(&h, 201, cx);
    assert!(matches!(h.api.reply_for(201), Some(Err(_))), "one count for both");
    assert_eq!(cx.opened_url().as_deref(), Some("http://127.0.0.1:3000/"));

    h.clock.advance(OPEN_WINDOW);
    let longest = &long[..MAX_URL];
    open_url(&h, 202, longest, cx);
    assert_eq!(asked_url(&h, 202, cx), longest);
    stopped(&h, "boom", cx);
    answer(&h, 202, true, cx);
    assert!(matches!(h.api.reply_for(202), Some(Err(_))));
    assert_eq!(dialogs(&h).1, [202]);
    assert_eq!(cx.opened_url().as_deref(), Some("http://127.0.0.1:3000/"));
}

#[gpui::test]
fn open_servers_are_kept_until_the_run_ends(cx: &mut TestAppContext) {
    let h = setup(Some("/ws"), vec![granted_ext(1, json!({}))], cx);
    let ports = |cx: &mut TestAppContext| h.host.read_with(cx, |host, _| host.servers("todo-ext").to_vec());
    let run = |cx: &mut TestAppContext| {
        h.host.update(cx, |host, cx| {
            host.restart("todo-ext", cx);
            host.on_event(ExtEvent::Started { ext: "todo-ext".into() }, cx);
        });
        servers(&h, "todo-ext", &[3000, 4000], cx);
        assert_eq!(ports(cx), [3000, 4000]);
    };
    servers(&h, "nobody", &[3000], cx);
    servers(&h, "todo-ext", &[3000], cx);
    assert!(ports(cx).is_empty(), "nothing runs");
    assert!(h.host.read_with(cx, |host, _| host.servers("nobody").is_empty()));

    run(cx);
    servers(&h, "todo-ext", &[4000], cx);
    assert_eq!(ports(cx), [4000]);
    stopped(&h, "boom", cx);
    assert!(ports(cx).is_empty());
    servers(&h, "todo-ext", &[3000], cx);
    assert!(ports(cx).is_empty(), "told late");

    run(cx);
    h.host.update(cx, |host, cx| host.restart("todo-ext", cx));
    assert!(ports(cx).is_empty());
    // One that fails to start.
    servers(&h, "todo-ext", &[3000], cx);
    h.api.resolve_last_start(Err("boom".into()));
    cx.run_until_parked();
    assert!(ports(cx).is_empty());

    run(cx);
    save(&h, granted_ext(1, json!({ "git.read": true })), cx);
    assert!(ports(cx).is_empty(), "allowed something else");
    run(cx);
    save(&h, granted_ext(2, json!({ "git.read": true })), cx);
    assert!(ports(cx).is_empty(), "saved anew");
    run(cx);
    h.host.update(cx, |host, cx| host.stop_all(cx));
    assert!(ports(cx).is_empty());
    run(cx);
    save(&h, InstalledExtension { enabled: false, ..granted_ext(2, json!({})) }, cx);
    assert!(ports(cx).is_empty());
    save(&h, granted_ext(2, json!({})), cx);
    run(cx);
    h.host.update(cx, |host, cx| host.sync_installed(&[], true, cx));
    assert!(ports(cx).is_empty());
}

/// The extension requesting to run in the background and to read Git, with this granted.
fn background_ext(at: u64, granted: Value) -> InstalledExtension {
    let mut one = InstalledExtension { installed_at: at, ..todo_ext(true) };
    one.manifest.contributes["code"]["permissions"] = json!({ "background": true, "git.read": true });
    one.granted = granted.as_object().unwrap().clone();
    one
}

fn background() -> Value {
    json!({ "background": true })
}

fn wait(by: Duration, cx: &mut TestAppContext) {
    cx.executor().advance_clock(by);
    cx.run_until_parked();
}

/// What `connect` does, which needs a real backend for its events.
fn connected(h: &Harness, cx: &mut TestAppContext) {
    h.host.update(cx, |host, cx| host.start_background_later(cx));
    cx.run_until_parked();
}

/// With one running in the background, no view of it on screen.
fn in_background(cx: &mut TestAppContext) -> Harness {
    let h = setup(None, vec![background_ext(1, background())], cx);
    connected(&h, cx);
    wait(BACKGROUND_DELAY, cx);
    assert_eq!(h.api.starts(), 1);
    started(&h, cx);
    h
}

fn state(h: &Harness, cx: &mut TestAppContext) -> ExtState {
    h.host.read_with(cx, |host, _| host.state("todo-ext"))
}

fn show(h: &Harness, shown: bool, cx: &mut TestAppContext) {
    let key = PageKey::side("todo-ext", "todos");
    h.host.update(cx, |host, cx| host.set_visible(shown.then_some(key).into_iter().collect(), cx));
    cx.run_until_parked();
}

const ALMOST: Duration = Duration::from_millis(1);

#[gpui::test]
fn background_extensions_start_a_while_after_baton(cx: &mut TestAppContext) {
    // One doesn't request it.
    let h = setup(None, vec![other_ext(), background_ext(1, background())], cx);
    wait(BACKGROUND_DELAY * 2, cx);
    assert_eq!((h.api.starts(), state(&h, cx)), (0, ExtState::Idle), "not connected");
    connected(&h, cx);
    wait(BACKGROUND_DELAY - ALMOST, cx);
    save(&h, background_ext(2, background()), cx);
    assert_eq!(h.api.starts(), 0, "too early");
    h.host.update(cx, |host, cx| host.sync_installed(&[other_ext(), background_ext(2, background())], true, cx));
    wait(ALMOST, cx);
    assert_eq!((h.api.start_count("todo-ext"), h.api.starts()), (1, 1));
    started(&h, cx);
    wait(CRASH_WINDOW, cx);
    assert_eq!((h.api.starts(), state(&h, cx)), (1, ExtState::Running));
}

#[gpui::test]
fn background_extensions_start_at_once_later_on(cx: &mut TestAppContext) {
    // Also when the list comes after the delay.
    let h = setup(None, Vec::new(), cx);
    connected(&h, cx);
    wait(BACKGROUND_DELAY, cx);
    save(&h, background_ext(1, background()), cx);
    assert_eq!(h.api.starts(), 1, "installed");
    started(&h, cx);
    save(&h, background_ext(1, background()), cx);
    assert_eq!(h.api.starts(), 1, "nothing changed");
    save(&h, background_ext(2, background()), cx);
    assert_eq!((h.api.starts(), h.api.stops()), (2, 1), "updated");
    started(&h, cx);
    save(&h, InstalledExtension { enabled: false, ..background_ext(2, background()) }, cx);
    assert_eq!((h.api.starts(), h.api.stops()), (2, 2));
    save(&h, background_ext(2, background()), cx);
    assert_eq!(h.api.starts(), 3, "enabled");
    started(&h, cx);

    // Granted later, and not before.
    h.host.update(cx, |host, cx| host.sync_installed(&[], true, cx));
    save(&h, background_ext(3, json!({ "git.read": true })), cx);
    wait(BACKGROUND_RETRY, cx);
    assert_eq!((h.api.starts(), state(&h, cx)), (3, ExtState::Idle), "not granted");
    save(&h, background_ext(3, background()), cx);
    assert_eq!(h.api.starts(), 4, "granted");
    // Another grant restarts it once.
    started(&h, cx);
    save(&h, background_ext(3, json!({ "background": true, "git.read": true })), cx);
    assert_eq!(h.api.starts(), 5);
}

#[gpui::test]
fn a_background_extension_that_stopped_starts_again_until_it_is_blocked(cx: &mut TestAppContext) {
    let h = in_background(cx);
    for starts in 1..MAX_CRASHES {
        stopped(&h, "boom", cx);
        wait(BACKGROUND_RETRY - ALMOST, cx);
        assert_eq!((h.api.starts(), state(&h, cx)), (starts, ExtState::Failed("boom".into())), "too early");
        wait(ALMOST, cx);
        assert_eq!(h.api.starts(), starts + 1);
        started(&h, cx);
    }
    stopped(&h, "boom", cx);
    wait(CRASH_WINDOW, cx);
    save(&h, background_ext(1, background()), cx);
    assert_eq!(h.api.starts(), MAX_CRASHES, "blocked");
    assert!(h.host.read_with(cx, |host, _| host.auto_start_blocked("todo-ext")));

    h.host.update(cx, |host, cx| host.restart("todo-ext", cx));
    assert_eq!(h.api.starts(), MAX_CRASHES + 1);
    started(&h, cx);
    stopped(&h, "boom", cx);
    wait(BACKGROUND_RETRY, cx);
    assert_eq!(h.api.starts(), MAX_CRASHES + 2, "counted anew");
}

#[gpui::test]
fn only_background_extensions_start_again(cx: &mut TestAppContext) {
    let h = setup(Some("/ws"), vec![background_ext(1, json!({}))], cx);
    connected(&h, cx);
    wait(BACKGROUND_DELAY, cx);
    show(&h, true, cx);
    started(&h, cx);
    stopped(&h, "boom", cx);
    wait(BACKGROUND_RETRY * 2, cx);
    assert_eq!(h.api.starts(), 1);
}

#[gpui::test]
fn a_view_shown_meanwhile_starts_it_only_once(cx: &mut TestAppContext) {
    let h = setup(Some("/ws"), vec![background_ext(1, background())], cx);
    connected(&h, cx);
    show(&h, true, cx);
    assert_eq!(h.api.starts(), 1);
    wait(BACKGROUND_DELAY, cx);
    assert_eq!(h.api.starts(), 1, "before the delay was over");
    started(&h, cx);
    show(&h, false, cx);

    // Shown while it waits. The next stop then waits its full time.
    stopped(&h, "boom", cx);
    wait(BACKGROUND_RETRY / 2, cx);
    show(&h, true, cx);
    assert_eq!(h.api.starts(), 2);
    started(&h, cx);
    stopped(&h, "boom", cx);
    wait(BACKGROUND_RETRY / 2, cx);
    assert_eq!(h.api.starts(), 2, "the timer of the run before");
    wait(BACKGROUND_RETRY / 2, cx);
    assert_eq!(h.api.starts(), 3);
}

#[gpui::test]
fn pages_are_loaded_from_the_new_run(cx: &mut TestAppContext) {
    let h = setup(Some("/ws"), vec![background_ext(1, background())], cx);
    connected(&h, cx);
    show(&h, true, cx);
    started(&h, cx);
    h.api.resolve_call(0, Ok(list_page(None, "하나")));
    cx.run_until_parked();
    h.clock.advance(BACKGROUND_RETRY);
    stopped(&h, "boom", cx);
    wait(BACKGROUND_RETRY, cx);
    started(&h, cx);
    assert_eq!(h.api.call_count(), 2, "on screen");
    h.api.resolve_call(1, Ok(list_page(None, "둘")));
    cx.run_until_parked();
    assert_eq!(side(&h, cx), (Some("둘".into()), false));

    show(&h, false, cx);
    h.clock.advance(BACKGROUND_RETRY);
    stopped(&h, "boom", cx);
    wait(BACKGROUND_RETRY, cx);
    started(&h, cx);
    assert_eq!(h.api.call_count(), 2, "hidden");
    show(&h, true, cx);
    assert_eq!(h.api.call_count(), 3, "shown again");
}

#[gpui::test]
fn without_the_permission_it_stops_unless_it_is_on_screen(cx: &mut TestAppContext) {
    let h = in_background(cx);
    save(&h, background_ext(1, json!({ "git.read": true })), cx);
    assert_eq!((h.api.starts(), h.api.stops(), state(&h, cx)), (1, 1, ExtState::Idle));
    // Its start is told late.
    h.host.update(cx, |host, cx| host.on_event(ExtEvent::Started { ext: "todo-ext".into() }, cx));
    assert_eq!(state(&h, cx), ExtState::Idle);

    show(&h, true, cx);
    assert_eq!(h.api.starts(), 2, "needed");
    started(&h, cx);
    save(&h, background_ext(1, background()), cx);
    started(&h, cx);
    assert_eq!((h.api.starts(), h.api.stops()), (3, 2));
    save(&h, background_ext(1, json!({})), cx);
    assert_eq!((h.api.starts(), h.api.stops(), state(&h, cx)), (4, 3, ExtState::Starting));
}

#[gpui::test]
fn what_changes_while_it_waits_ends_the_waiting(cx: &mut TestAppContext) {
    let h = in_background(cx);
    stopped(&h, "boom", cx);
    save(&h, InstalledExtension { enabled: false, ..background_ext(1, background()) }, cx);
    wait(BACKGROUND_RETRY * 2, cx);
    assert_eq!(h.api.starts(), 1, "disabled");

    // Enabled again while the old timer would still run: it has nothing to do with the new run.
    save(&h, background_ext(1, background()), cx);
    started(&h, cx);
    stopped(&h, "boom", cx);
    wait(BACKGROUND_RETRY / 2, cx);
    save(&h, InstalledExtension { enabled: false, ..background_ext(1, background()) }, cx);
    save(&h, background_ext(1, background()), cx);
    started(&h, cx);
    stopped(&h, "boom", cx);
    assert_eq!(h.api.starts(), 3);
    wait(BACKGROUND_RETRY / 2, cx);
    assert_eq!(h.api.starts(), 3);
    wait(BACKGROUND_RETRY / 2, cx);
    assert_eq!(h.api.starts(), 4);

    started(&h, cx);
    stopped(&h, "boom", cx);
    save(&h, background_ext(1, json!({})), cx);
    wait(BACKGROUND_RETRY * 2, cx);
    assert_eq!((h.api.starts(), state(&h, cx)), (4, ExtState::Idle), "no longer allowed");
}

#[gpui::test]
fn nothing_starts_after_stop_all(cx: &mut TestAppContext) {
    let h = setup(None, vec![background_ext(1, background())], cx);
    connected(&h, cx);
    h.host.update(cx, |host, cx| host.stop_all(cx));
    wait(BACKGROUND_DELAY * 2, cx);
    save(&h, background_ext(2, background()), cx);
    assert_eq!(h.api.starts(), 0);

    let h = in_background(cx);
    stopped(&h, "boom", cx);
    h.host.update(cx, |host, cx| host.stop_all(cx));
    // The end of a run may still be on its way.
    wait(BACKGROUND_RETRY, cx);
    stopped(&h, "boom", cx);
    wait(BACKGROUND_RETRY * 2, cx);
    assert_eq!(h.api.starts(), 1);
}

#[gpui::test]
fn a_background_extension_that_cannot_start_is_not_tried_again(cx: &mut TestAppContext) {
    let h = setup(None, vec![background_ext(1, background())], cx);
    connected(&h, cx);
    wait(BACKGROUND_DELAY, cx);
    h.api.resolve_last_start(Err("main.js를 읽지 못했어요.".into()));
    cx.run_until_parked();
    wait(BACKGROUND_RETRY * 2, cx);
    save(&h, background_ext(1, background()), cx);
    assert_eq!(h.api.starts(), 1);
    assert!(matches!(state(&h, cx), ExtState::Failed(_)));
    save(&h, background_ext(2, background()), cx);
    assert_eq!(h.api.starts(), 2, "changed");
}

#[gpui::test]
fn save_and_open_file_questions_queue_rate_limit_and_cancel_on_stop(cx: &mut TestAppContext) {
    let h = both_running(cx);
    let save_ask = Ask::SaveFile { name: format!(" report\n\u{202e}{}.csv", "a".repeat(250)) };
    let open_ask = Ask::OpenFile { write: true, create: true };
    // Even behind a full confirm queue, file questions get their turn.
    for id in 1..=(MAX_WAITING_DIALOGS as u64 + 1) {
        confirm(&h, id, cx);
    }
    ask(&h, 30, "todo-ext", save_ask, cx);
    ask(&h, 31, "todo-ext", open_ask, cx);
    ask(&h, 32, "other-ext", Ask::OpenFile { write: false, create: false }, cx);
    assert!(h.api.answers().is_empty());

    let picked_save = std::env::temp_dir().join("chosen.csv");
    let picked_open = std::env::temp_dir().join("opened.db");
    h.host.update(cx, |host, cx| {
        for id in 1..=6 {
            host.answer_dialog(id, Ok(json!(true)), cx);
        }
        assert!(host.is_asking(30));
        host.answer_question(30, Answer::Path(picked_save.clone()), cx);
        // Second answer for the same id is ignored.
        host.answer_question(30, Answer::Deny, cx);
        assert!(host.is_asking(31));
        host.answer_question(31, Answer::Path(picked_open.clone()), cx);
        assert!(host.is_asking(32));
        host.answer_question(32, Answer::Deny, cx);
        assert!(!host.is_asking(32));
    });
    cx.run_until_parked();

    assert_eq!(
        h.api.answers(),
        [
            (30, format!("Path {}", picked_save.display())),
            (31, format!("Path {}", picked_open.display())),
            (32, "Deny".to_owned()),
        ]
    );
    let events = h.events.borrow();
    let shown_name = events.iter().find_map(|event| match event {
        ExtHostEvent::ShowDialog(ExtDialogRequest {
            request_id: 30,
            kind: ExtDialogKind::SaveFile { name },
            ..
        }) => Some(name.clone()),
        _ => None,
    });
    let shown_name = shown_name.unwrap();
    assert!(shown_name.starts_with("report a") && shown_name.ends_with('…') && shown_name.chars().count() == 201, "{shown_name}");
    assert!(events.iter().any(|event| matches!(
        event,
        ExtHostEvent::ShowDialog(ExtDialogRequest {
            request_id: 31,
            kind: ExtDialogKind::OpenFile { write: true, create: true },
            ..
        })
    )));
    drop(events);

    // Stopping cancels active and queued file questions without affecting the other extension.
    ask(&h, 40, "todo-ext", Ask::SaveFile { name: "a.csv".into() }, cx);
    ask(&h, 41, "other-ext", Ask::OpenFile { write: false, create: false }, cx);
    ask(&h, 42, "todo-ext", Ask::OpenFile { write: true, create: false }, cx);
    stopped(&h, "boom", cx);
    assert_eq!(h.api.answers()[3..], [(40, "Deny".to_owned()), (42, "Deny".to_owned())]);
    assert!(h.host.read_with(cx, |host, _| host.is_asking(41)));
    h.host.update(cx, |host, cx| host.answer_question(41, Answer::Deny, cx));

    // Rate limiting applies via the shared question slot counter.
    h.clock.advance(OPEN_WINDOW);
    for id in 0..=(MAX_OPENS as u64) {
        ask(&h, 100 + id, "other-ext", Ask::SaveFile { name: "x.csv".into() }, cx);
        h.host.update(cx, |host, cx| host.answer_question(100 + id, Answer::Deny, cx));
    }
    assert_eq!(h.api.answers().last(), Some(&(100 + MAX_OPENS as u64, "Deny".to_owned())));

    // Ask::PemFile routes to ExtDialogKind::PemFile and answers via Answer::Path.
    h.clock.advance(OPEN_WINDOW);
    ask(&h, 200, "other-ext", Ask::PemFile, cx);
    assert!(h.events.borrow().iter().any(|event| matches!(
        event,
        ExtHostEvent::ShowDialog(ExtDialogRequest { request_id: 200, kind: ExtDialogKind::PemFile, .. })
    )));
    let picked_pem = std::env::temp_dir().join("ca.pem");
    h.host.update(cx, |host, cx| host.answer_question(200, Answer::Path(picked_pem.clone()), cx));
    cx.run_until_parked();
    assert_eq!(h.api.answers().last(), Some(&(200, format!("Path {}", picked_pem.display()))));
}
