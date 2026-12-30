use std::{
    cell::Cell,
    prelude::v1::test,
    rc::Rc,
    sync::atomic::{AtomicUsize, Ordering},
};

use gpui::TestAppContext;
use serde_json::json;

use super::*;

static TEMP_SEQ: AtomicUsize = AtomicUsize::new(0);

fn temp_file(tag: &str) -> PathBuf {
    let n = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("baton-notices-{tag}-{}-{n}", std::process::id())).join("notifications.json")
}

#[gpui::test]
fn post_ordering_unread_remove_and_clear(cx: &mut TestAppContext) {
    let store = cx.new(|_| Notices::new(None));
    let (id1, id2) = store.update(cx, |n, cx| {
        let a = n.post_at(NewNotice::info("First"), 1_000, cx).unwrap();
        let b = n.post_at(NewNotice::error("Second").title("Oops"), 2_000, cx).unwrap();
        // Blank notice is ignored.
        assert!(n.post_at(NewNotice::info("   "), 3_000, cx).is_none());
        (a, b)
    });
    store.read_with(cx, |n, _| {
        assert_eq!(n.len(), 2);
        assert_eq!(n.unread(), 2);
        let bodies: Vec<_> = n.iter().map(|i| i.body.as_str()).collect();
        assert_eq!(bodies, ["Second", "First"]);
        assert_eq!(n.iter().next().unwrap().title.as_deref(), Some("Oops"));
    });

    store.update(cx, |n, cx| assert!(n.remove(id2, cx)));
    store.read_with(cx, |n, _| {
        assert_eq!(n.len(), 1);
        assert_eq!(n.iter().next().unwrap().id, id1);
    });

    store.update(cx, |n, cx| n.mark_all_read(cx));
    store.read_with(cx, |n, _| assert_eq!(n.unread(), 0));

    store.update(cx, |n, cx| n.clear(cx));
    store.read_with(cx, |n, _| assert!(n.is_empty()));
}

#[gpui::test]
fn key_replaces_moves_to_top_unread_and_withdraw_removes(cx: &mut TestAppContext) {
    let store = cx.new(|_| Notices::new(None));
    store.update(cx, |n, cx| {
        n.post_at(NewNotice::info("Codex 2.18.0").key("agent-update:codex"), 1_000, cx);
        n.post_at(NewNotice::info("Other"), 2_000, cx);
        n.mark_all_read(cx);
        assert_eq!(n.unread(), 0);

        n.post_at(NewNotice::info("Codex 2.19.0").key("agent-update:codex"), 3_000, cx);
    });
    store.read_with(cx, |n, _| {
        assert_eq!(n.len(), 2);
        assert_eq!(n.unread(), 1);
        let first = n.iter().next().unwrap();
        assert_eq!(first.body, "Codex 2.19.0");
        assert!(!first.read);
        assert_eq!(first.count, 1);
    });

    store.update(cx, |n, cx| {
        assert!(n.mark_read_by_key("agent-update:codex", cx));
        assert!(!n.mark_read_by_key("agent-update:codex", cx));
    });
    store.read_with(cx, |n, _| assert_eq!(n.unread(), 0));

    store.update(cx, |n, cx| {
        assert!(n.withdraw("agent-update:codex", cx));
        assert!(!n.withdraw("agent-update:codex", cx));
    });
    store.read_with(cx, |n, _| {
        assert_eq!(n.len(), 1);
        assert_eq!(n.iter().next().unwrap().body, "Other");
    });
}

#[gpui::test]
fn dedupe_merges_identical_within_ten_seconds_and_splits_after(cx: &mut TestAppContext) {
    let store = cx.new(|_| Notices::new(None));
    store.update(cx, |n, cx| {
        n.post_at(NewNotice::warning("Rate limited").target(Target::Chat("c:1".into())), 10_000, cx);
        n.post_at(NewNotice::info("Middle"), 12_000, cx);
        n.mark_all_read(cx);
        // Same tone/title/body/target within 10 s -> merges, moves to top, unread, count = 2.
        n.post_at(NewNotice::warning("Rate limited").target(Target::Chat("c:1".into())), 15_000, cx);
        n.post_at(NewNotice::warning("Rate limited").target(Target::Chat("c:1".into())), 20_000, cx);
    });
    store.read_with(cx, |n, _| {
        assert_eq!(n.len(), 2);
        let top = n.iter().next().unwrap();
        assert_eq!(top.body, "Rate limited");
        assert_eq!(top.count, 3);
        assert!(!top.read);
    });

    // Different target does not merge.
    store.update(cx, |n, cx| {
        n.post_at(NewNotice::warning("Rate limited").target(Target::Chat("c:2".into())), 21_000, cx);
        // Past 10 s from 20_000 -> new entry.
        n.post_at(NewNotice::warning("Rate limited").target(Target::Chat("c:1".into())), 35_000, cx);
    });
    store.read_with(cx, |n, _| {
        assert_eq!(n.len(), 4);
        assert_eq!(n.iter().next().unwrap().count, 1);
    });
}

#[gpui::test]
fn enforces_count_and_text_limits(cx: &mut TestAppContext) {
    let store = cx.new(|_| Notices::new(None));
    store.update(cx, |n, cx| {
        for i in 0..(MAX_NOTICES + 25) {
            n.post_at(NewNotice::info(format!("Notice {i}")), (i as u64) * 20_000, cx);
        }
        let huge = "가".repeat(MAX_TEXT_CHARS + 500);
        n.post_at(NewNotice::error(huge.clone()).title(huge), 99_999_999, cx);
    });
    store.read_with(cx, |n, _| {
        assert_eq!(n.len(), MAX_NOTICES);
        let top = n.iter().next().unwrap();
        assert_eq!(top.body.chars().count(), MAX_TEXT_CHARS);
        assert!(top.body.ends_with('…'));
        assert_eq!(top.title.as_deref().unwrap().chars().count(), MAX_TEXT_CHARS);
    });
}

#[gpui::test]
fn saves_debounced_reloads_without_action_and_ignores_broken_or_newer_files(cx: &mut TestAppContext) {
    let path = temp_file("persist");
    let clicked = Rc::new(Cell::new(false));
    let flag = clicked.clone();

    let store = cx.new(|_| Notices::new(Some(path.clone())));
    store.update(cx, |n, cx| {
        n.post_at(
            NewNotice::success("Codex 2.19.0 is available")
                .title("Update")
                .target(Target::Settings("about"))
                .key("agent-update:codex")
                .action("Update", move |_, _| flag.set(true)),
            50_000,
            cx,
        );
        n.post_at(NewNotice::warning("Check chat").target(Target::Chat("claude:s1".into())), 55_000, cx);
    });
    // Not written before debounce expires.
    assert!(!path.exists());

    cx.executor().advance_clock(SAVE_DEBOUNCE);
    cx.run_until_parked();
    assert!(path.exists());

    // Reload: items, targets, keys, read flags survive; actions are omitted.
    let reloaded = Notices::new(Some(path.clone()));
    assert_eq!(reloaded.len(), 2);
    let items: Vec<_> = reloaded.iter().collect();
    assert_eq!(items[0].body, "Check chat");
    assert_eq!(items[0].target, Target::Chat("claude:s1".into()));
    assert_eq!(items[1].body, "Codex 2.19.0 is available");
    assert_eq!(items[1].title.as_deref(), Some("Update"));
    assert_eq!(items[1].target, Target::Settings("about"));
    assert_eq!(items[1].key.as_deref(), Some("agent-update:codex"));
    assert!(items[1].action.is_none());

    // Broken JSON is ignored safely.
    std::fs::write(&path, "{ not valid json").unwrap();
    let broken = Notices::new(Some(path.clone()));
    assert!(broken.is_empty());

    // Newer format version is ignored safely and not overwritten.
    let newer_json = json!({ "version": FILE_VERSION + 1, "notices": [] }).to_string();
    std::fs::write(&path, &newer_json).unwrap();
    let newer_store = cx.new(|_| Notices::new(Some(path.clone())));
    newer_store.read_with(cx, |n, _| assert!(n.is_empty()));
    newer_store.update(cx, |n, cx| {
        n.post_at(NewNotice::info("Should not clobber newer format"), 60_000, cx);
        n.flush();
    });
    assert_eq!(std::fs::read_to_string(&path).unwrap(), newer_json);

    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn formats_relative_time_and_dates() {
    let now = 1_767_000_000_000_u64; // 2025-12-29
    assert_eq!(format_time(now - 10_000, now), "just now");
    assert_eq!(format_time(now - 5 * 60_000, now), "5 minutes ago");
    assert_eq!(format_time(now - 2 * 3_600_000, now), "2 hours ago");
    assert_eq!(format_time(now - 25 * 3_600_000, now), "Yesterday");
    let older = format_time(now - 10 * 86_400_000, now);
    assert!(!older.is_empty() && older != "Yesterday" && !older.contains("ago"));
}

// ---- integration & UI tests ----

use baton_bridge::{Download, InstallKind, Release};
use baton_model::{Action, AppState, ElicitationRequest, ElicitationSchema, WindowId};
use gpui::{Empty, Modifiers, MouseButton, VisualTestContext};
use gpui_component::Root;

use crate::{
    code::tests::TempFolder,
    commands,
    notify::{self, NotifySettings},
    shell,
    shell_demo::{agent, session},
    shell_frame::Frame,
    shell_menu,
    shell_saved::Saved,
    store::{
        Store,
        tests::{end_turn, fake, finish, open as open_store, put, send},
    },
    store_api::Reply,
    toast::{self, Toast},
    update::{NextDownload, UpdateApi, Updates},
    windows,
};

fn click(selector: &'static str, cx: &mut VisualTestContext) {
    let place = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn")).center();
    cx.simulate_mouse_down(place, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(place, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn toast_push_records_and_brief_does_not(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let notices = cx.update(|cx| install(None, cx));
    let (_, cx) = cx.add_window_view(|window, cx| Root::new(cx.new(|_| Empty), window, cx));
    cx.update(|window, cx| {
        toast::brief(window, Toast::info("Up to date"), cx);
        toast::push(window, Toast::error("Disk full").target(Target::Extension("ext-a".into())), cx);
    });
    cx.run_until_parked();
    notices.read_with(cx, |n, _| {
        assert_eq!(n.len(), 1);
        let item = n.iter().next().unwrap();
        assert_eq!(item.tone, Tone::Error);
        assert_eq!(item.body, "Disk full");
        assert_eq!(item.target, Target::Extension("ext-a".into()));
    });
}

#[gpui::test]
fn store_notice_records_unless_chat_visible_in_active_window_and_marks_answered_read(cx: &mut TestAppContext) {
    let notices = cx.update(|cx| install(None, cx));
    let api = fake();
    put(&api, "s1", json!({ "title": "First chat" }));
    put(&api, "s2", json!({ "title": "Second chat" }));
    let store = open_store(&api, None, cx);
    let frame = cx.new(|cx| Frame::new(store.clone(), Saved::default(), None, cx));
    let (_, cx) = cx.add_window_view(|_, _| Empty);
    cx.update(|window, cx| {
        cx.set_app_identity(crate::edition::APP_ID, crate::edition::APP_NAME);
        notify::install(&frame, cx);
        // Disable all desktop notifications: centre must STILL record!
        NotifySettings { enabled: false, ..NotifySettings::default() }.save(cx);
        window.activate_window();
    });
    // Show s1 in the active window.
    frame.update(cx, |f, cx| f.open("claude:s1", cx));
    cx.run_until_parked();

    // 1. Permission on VISIBLE chat s1 in active window -> NOT recorded.
    store.update(cx, |s, cx| {
        s.receive(
            vec![(
                "acp-permission".into(),
                json!({ "key": "p-vis", "agentId": "claude", "sessionId": "s1", "toolCall": { "title": "ls" }, "options": [] }),
            )],
            cx,
        );
    });
    cx.run_until_parked();
    notices.read_with(cx, |n, _| assert!(n.is_empty(), "visible chat in active window is skipped"));

    // 2. Permission on NON-visible chat s2 while window IS active and desktop notifications OFF -> recorded.
    store.update(cx, |s, cx| {
        s.receive(
            vec![(
                "acp-permission".into(),
                json!({ "key": "p-bg", "agentId": "claude", "sessionId": "s2", "toolCall": { "title": "cargo test" }, "options": [] }),
            )],
            cx,
        );
    });
    cx.run_until_parked();
    notices.read_with(cx, |n, _| {
        assert_eq!(n.len(), 1);
        assert_eq!(n.unread(), 1);
        let item = n.iter().next().unwrap();
        assert_eq!(item.title.as_deref(), Some("Second chat"));
        assert_eq!(item.body, "Permission needed: cargo test");
        assert_eq!(item.target, Target::Chat("claude:s2".into()));
    });

    // Answering the permission marks its notice read.
    store.update(cx, |s, cx| s.answer_permission("p-bg", Some("allow".into()), cx));
    cx.run_until_parked();
    notices.read_with(cx, |n, _| assert_eq!(n.unread(), 0));

    // 3. Question on s2 -> recorded; answering it marks it read.
    let elic = ElicitationRequest {
        key: "q1".into(),
        agent_id: "claude".into(),
        session_id: "s2".into(),
        tool_call_id: None,
        message: "Pick a DB?".into(),
        requested_schema: ElicitationSchema::default(),
        meta: Some(serde_json::Map::new()),
        late: false,
    };
    store.update(cx, |s, cx| s.receive(vec![("acp-elicitation".into(), serde_json::to_value(elic).unwrap())], cx));
    cx.run_until_parked();
    notices.read_with(cx, |n, _| assert_eq!(n.unread(), 1));
    store.update(cx, |s, cx| s.answer_question("q1", "cancel", None, cx));
    cx.run_until_parked();
    notices.read_with(cx, |n, _| assert_eq!(n.unread(), 0));

    // 4. Turn finished on s1 while window is inactive -> recorded even though s1 is the active tab.
    cx.deactivate_window();
    store.update(cx, |s, cx| {
        s.apply(Action::Attached { key: "claude:s1".into(), config_options: vec![], modes: None }, cx);
    });
    send(&store, "claude:s1", "hi", cx);
    finish(&api, end_turn(), cx);
    cx.run_until_parked();
    notices.read_with(cx, |n, _| {
        assert_eq!(n.unread(), 1);
        let top = n.iter().next().unwrap();
        assert_eq!(top.body, "Response finished");
        assert_eq!(top.target, Target::Chat("claude:s1".into()));
    });
}

struct FakeUpdateApi {
    release: Option<Release>,
}

impl UpdateApi for FakeUpdateApi {
    fn kind(&self) -> InstallKind {
        InstallKind::Installed
    }
    fn exits_to_install(&self) -> bool {
        false
    }
    fn restart_path(&self) -> Option<PathBuf> {
        None
    }
    fn check(&self) -> Reply<Result<Option<Release>, String>> {
        let release = self.release.clone();
        Box::pin(async move { Ok(release) })
    }
    fn download(&self) -> NextDownload {
        Box::new(|| Box::pin(async { Download::Done(Ok(())) }))
    }
    fn install(&self) -> Reply<Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

#[gpui::test]
fn app_update_available_posts_keyed_about_notice(cx: &mut TestAppContext) {
    let notices = cx.update(|cx| install(None, cx));
    let updates = cx.new(|_| Updates::default());
    let api = Rc::new(FakeUpdateApi {
        release: Some(Release { version: "0.9.0".into(), notes: Some("Faster startup".into()) }),
    });
    updates.update(cx, |u, cx| {
        u.connect(api, cx);
        u.check(true, cx);
    });
    cx.run_until_parked();
    notices.read_with(cx, |n, _| {
        assert_eq!(n.len(), 1);
        let item = n.iter().next().unwrap();
        assert_eq!(item.key.as_deref(), Some("app-update"));
        assert_eq!(item.target, Target::Settings("about"));
        assert_eq!(item.title.as_deref(), Some("Version 0.9.0 is available"));
        assert_eq!(item.body, "Faster startup");
    });
}

#[gpui::test]
fn rail_badge_open_close_marks_read_and_row_interactions(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let notices = cx.update(|cx| install(None, cx));
    let folder = TempFolder::new("notice-ui", &[("a.rs", "fn main() {}\n")]);
    let mut state = AppState::new();
    state.apply(Action::Agents { agents: vec![agent("claude", "Claude Code", true)] });
    state.workspaces.push(folder.path().to_owned());
    state.workspace = Some(folder.path().to_owned());
    state.sessions.push(session("claude:s1", folder.path(), 10));
    state.sessions.push(session("claude:s2", folder.path(), 20));

    let store = cx.new(|_| Store::offline(state));
    let frame = cx.new(|cx| Frame::new(store.clone(), Saved::default(), None, cx));
    cx.update(|cx| shell_menu::install_with(&frame, false, cx));
    let (_, cx) = cx.add_window_view(|window, cx| Root::new(shell::test_view(frame.clone(), window, cx), window, cx));
    cx.run_until_parked();

    // Initially no unread badge.
    assert!(cx.debug_bounds("notifications").is_some());
    assert!(cx.debug_bounds("notifications-badge").is_none());

    // Open empty popover -> shows empty state, no "Clear all".
    click("notifications", cx);
    assert!(cx.debug_bounds("notifications-popover").is_some());
    assert!(cx.debug_bounds("notifications-empty").is_some());
    assert!(cx.debug_bounds("notifications-clear").is_none());

    // Escape closes popover.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("notifications-popover").is_none());

    // Post notices: chat target, dead chat target, action button.
    let acted = Rc::new(Cell::new(false));
    let acted_flag = acted.clone();
    let (chat_id, dead_id, action_id) = notices.update(cx, |n, cx| {
        let a = n.post(NewNotice::info("Chat s1 done").target(Target::Chat("claude:s1".into())), cx).unwrap();
        let b = n.post(NewNotice::warning("Deleted chat").target(Target::Chat("claude:gone".into())), cx).unwrap();
        let c = n
            .post(NewNotice::success("Codex 2.19.0").action("Update", move |_, _| acted_flag.set(true)), cx)
            .unwrap();
        (a, b, c)
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("notifications-badge").is_some());

    // Opening hides the badge at once while unread marks stay visible inside the popover.
    click("notifications", cx);
    assert!(cx.debug_bounds("notifications-popover").is_some());
    assert!(cx.debug_bounds("notifications-badge").is_none());
    let unread_sel: &'static str = format!("notice-unread-{chat_id}").leak();
    assert!(cx.debug_bounds(unread_sel).is_some(), "unread mark stays visible while open");
    assert_eq!(notices.read_with(cx, |n, _| n.unread()), 3);

    // Clicking the dead chat row does nothing and keeps the popover open.
    let dead_sel: &'static str = format!("notice-row-{dead_id}").leak();
    click(dead_sel, cx);
    assert!(cx.debug_bounds("notifications-popover").is_some());

    // Closing with Escape marks everything read.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("notifications-popover").is_none());
    assert_eq!(notices.read_with(cx, |n, _| n.unread()), 0);
    assert!(cx.debug_bounds("notifications-badge").is_none());

    // Reopen and click the chat row -> opens claude:s1 and closes popover.
    assert_eq!(frame.read_with(cx, |f, cx| f.active_chat(cx).map(str::to_owned)), Some("claude:s2".into()));
    click("notifications", cx);
    let chat_sel: &'static str = format!("notice-row-{chat_id}").leak();
    click(chat_sel, cx);
    assert!(cx.debug_bounds("notifications-popover").is_none());
    assert_eq!(frame.read_with(cx, |f, cx| f.active_chat(cx).map(str::to_owned)), Some("claude:s1".into()));

    // Reopen and click the action button -> fires callback and closes popover.
    click("notifications", cx);
    let action_sel: &'static str = format!("notice-action-{action_id}").leak();
    click(action_sel, cx);
    assert!(acted.get());
    assert!(cx.debug_bounds("notifications-popover").is_none());

    // Reopen, remove one row with ×, then Clear all.
    click("notifications", cx);
    let remove_sel: &'static str = format!("notice-remove-{dead_id}").leak();
    click(remove_sel, cx);
    assert_eq!(notices.read_with(cx, |n, _| n.len()), 2);
    click("notifications-clear", cx);
    assert!(notices.read_with(cx, |n, _| n.is_empty()));
    assert!(cx.debug_bounds("notifications-empty").is_some());
}

#[gpui::test]
fn rail_notifications_works_without_folder_and_from_command(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    cx.update(|cx| {
        install(None, cx);
        post(NewNotice::info("Hello without folder"), cx);
    });
    let store = cx.new(|_| Store::offline(AppState::new()));
    let frame = cx.new(|cx| Frame::new(store, Saved::default(), None, cx));
    cx.update(|cx| shell_menu::install_with(&frame, false, cx));
    let (_, cx) = cx.add_window_view(|window, cx| Root::new(shell::test_view(frame.clone(), window, cx), window, cx));
    cx.run_until_parked();

    assert!(frame.read_with(cx, |f, cx| f.open_folder(cx).is_none()));
    assert!(cx.debug_bounds("notifications").is_some());
    assert!(cx.debug_bounds("notifications-badge").is_some());

    // Command palette has "Show notifications" and opens the popover.
    let found = cx.update(|_, cx| commands::find(&frame, "Show notifications", cx));
    let cmd = found.into_iter().map(|(c, _)| c).find(|c| c.id == "view.notifications").expect("command exists");
    cx.update(|window, cx| cmd.execute(&frame, window, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("notifications-popover").is_some());
}

#[gpui::test]
fn shared_across_two_windows_and_cross_window_chat_click(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_component::init(cx);
        cx.set_app_identity(crate::edition::APP_ID, crate::edition::APP_NAME);
    });
    let notices = cx.update(|cx| install(None, cx));
    let a = TempFolder::new("notice-win-a", &[("a.rs", "")]);
    let b = TempFolder::new("notice-win-b", &[("b.rs", "")]);

    let mut state = AppState::new();
    state.apply(Action::Agents { agents: vec![agent("claude", "Claude Code", true)] });
    state.workspaces = vec![a.path().to_owned(), b.path().to_owned()];
    state.workspace = Some(a.path().to_owned());
    state.sessions.push(session("claude:a1", a.path(), 10));
    state.sessions.push(session("claude:b1", b.path(), 20));
    state.sessions.push(session("claude:b2", b.path(), 30));

    let store = cx.new(|_| Store::offline(state));
    let first = cx.update(|cx| {
        windows::install(store.clone(), None, None, false, cx);
        let frame = cx.new(|cx| Frame::new(store.clone(), Saved::default(), None, cx));
        shell_menu::install_with(&frame, false, cx);
        windows::open_first(frame.clone(), None, cx, |_, _, _| {});
        frame
    });
    cx.run_until_parked();

    let second_id = cx.update(|cx| windows::open(Some(b.path().to_owned()), cx)).expect("second window");
    cx.run_until_parked();
    let (h0, _f0) = cx.update(|cx| windows::frame_and_handle(WindowId(0), cx).unwrap());
    let (h1, f1) = cx.update(|cx| windows::frame_and_handle(second_id, cx).unwrap());
    // Window 1 initially shows b2 (newest).
    assert_eq!(f1.read_with(cx, |f, cx| f.active_chat(cx).map(str::to_owned)), Some("claude:b2".into()));

    let mut v0 = VisualTestContext::from_window(h0.unwrap(), cx);
    let mut v1 = VisualTestContext::from_window(h1.unwrap(), cx);

    // Post a notice targeting b1 (owned by window 1): both windows show the unread badge.
    let id = notices.update(&mut v0, |n, cx| {
        n.post(NewNotice::info("Finish b1").target(Target::Chat("claude:b1".into())), cx).unwrap()
    });
    v0.run_until_parked();
    assert!(v0.debug_bounds("notifications-badge").is_some());
    assert!(v1.debug_bounds("notifications-badge").is_some());

    // Open popover in window 0 and click the b1 row -> activates window 1, opens b1 there, marks read in both!
    click("notifications", &mut v0);
    let row_sel: &'static str = format!("notice-row-{id}").leak();
    click(row_sel, &mut v0);
    assert_eq!(f1.read_with(&v1, |f, cx| f.active_chat(cx).map(str::to_owned)), Some("claude:b1".into()));
    assert_eq!(notices.read_with(&v0, |n, _| n.unread()), 0);
    // Window 1's badge is also gone.
    v1.run_until_parked();
    assert!(v1.debug_bounds("notifications-badge").is_none());
    let _ = first;
}
