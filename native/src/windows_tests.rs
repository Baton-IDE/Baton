//! Multi-window tests: opening, deduplicating, closing, leak check, actions, folder state hand-over
//! (with unsaved prompt and edit history), restore, background extensions, notifications, and update dialogs.

use std::{
    cell::RefCell,
    collections::BTreeMap,
    prelude::v1::test,
    rc::Rc,
    time::Duration,
};

use baton_core::extensions::InstalledExtension;
use baton_model::{Action, AppState, WindowId};
use gpui::{Entity, SystemNotificationResponse, TestAppContext};
use gpui_component::WindowExt as _;
use serde_json::json;

use super::*;
use crate::{
    code::{Doc, tests::TempFolder},
    ext_host::{BACKGROUND_DELAY, tests::FakeExtApi},
    extensions_panel::tests::FakeApi as FakeExtensionsApi,
    notify,
    panes::Zone,
    recent_folders,
    shell_demo::{agent, session},
    shell_frame::{Frame, SideView},
    shell_menu::{CloseTab, NewWindow, Quit, ShowSearch, TogglePanel, ToggleSide},
    shell_saved::{Saved, SavedWindow, Writer},
    store::Store,
    update::{UpdateEvent, Updates},
};

struct Harness {
    store: Entity<Store>,
    first: Entity<Frame>,
    ext_apis: Rc<RefCell<Vec<Rc<FakeExtApi>>>>,
}

fn state_with(folders: &[&str]) -> AppState {
    let mut state = AppState::new();
    state.apply(Action::Agents { agents: vec![agent("claude", "Claude Code", true)] });
    for (i, folder) in folders.iter().enumerate() {
        let path = (*folder).to_owned();
        if !state.workspaces.contains(&path) {
            state.workspaces.push(path.clone());
        }
        state.sessions.push(session(&format!("claude:s{i}"), &path, (i as u64 + 1) * 10));
    }
    if let Some(first) = folders.first() {
        state.workspace = Some((*first).to_owned());
    }
    state
}

fn setup(state: AppState, writer: Option<Writer>, cx: &mut TestAppContext) -> Harness {
    cx.update(|cx| {
        gpui_component::init(cx);
        cx.set_app_identity(edition::APP_ID, edition::APP_NAME);
    });
    let ext_apis: Rc<RefCell<Vec<Rc<FakeExtApi>>>> = Rc::default();
    let maker_apis = ext_apis.clone();
    let ext_maker: ExtMaker = Rc::new(move || {
        let api = Rc::new(FakeExtApi::default());
        maker_apis.borrow_mut().push(api.clone());
        (api, None)
    });
    let store = cx.new(|_| Store::offline(state));
    let first = cx.update(|cx| {
        install(store.clone(), Some(ext_maker), writer.clone(), false, cx);
        let frame = cx.new(|cx| Frame::new(store.clone(), Saved::default(), writer, cx));
        connect_ext_host(&frame, cx);
        shell_menu::install_with(&frame, false, cx);
        notify::install(&frame, cx);
        cx.on_window_closed(|cx, _| on_window_closed(cx)).detach();
        open_first(frame.clone(), None, cx, |_, _, _| {});
        frame
    });
    cx.run_until_parked();
    Harness { store, first, ext_apis }
}

fn bg_extension(id: &str) -> InstalledExtension {
    let manifest = json!({
        "id": id,
        "name": "BG Ext",
        "version": "1.0.0",
        "contributes": {
            "code": { "api": 1, "main": "main.js", "permissions": { "background": true } },
            "views": [{ "id": "v1", "title": "View", "icon": "list-checks", "place": "side" }]
        }
    });
    InstalledExtension {
        manifest: serde_json::from_value(manifest).unwrap(),
        enabled: true,
        installed_at: 1,
        source: "test".into(),
        granted: json!({ "background": true }).as_object().unwrap().clone(),
        origins: BTreeMap::new(),
    }
}

#[test]
fn window_title_includes_folder_when_open() {
    assert_eq!(window_title(None), edition::APP_NAME);
    assert_eq!(window_title(Some("/work/baton")), format!("baton — {}", edition::APP_NAME));
}

#[gpui::test]
fn open_duplicate_close_and_last_close_without_leaking_frame(cx: &mut TestAppContext) {
    let a = TempFolder::new("win-open-a", &[("a.rs", "fn a() {}\n")]);
    let b = TempFolder::new("win-open-b", &[("b.rs", "fn b() {}\n")]);
    let h = setup(state_with(&[a.path(), b.path()]), None, cx);
    assert_eq!(cx.update(|cx| count(cx)), 1);

    let second_id = cx.update(|cx| open(Some(b.path().to_owned()), cx)).expect("second window");
    cx.run_until_parked();
    assert!(cx.update(|cx| frame_of(second_id, cx).unwrap().read(cx).bounds().is_some()), "its place is saved before it is moved");
    assert_eq!(cx.update(|cx| count(cx)), 2);
    assert_eq!(h.store.read_with(cx, |s, _| s.state.workspace_of(second_id).map(str::to_owned)), Some(b.path().to_owned()));

    // Opening the same folder again brings the existing window forward instead of opening a third.
    let dup_id = cx.update(|cx| open(Some(b.path().to_owned()), cx));
    cx.run_until_parked();
    assert_eq!(dup_id, Some(second_id));
    assert_eq!(cx.update(|cx| count(cx)), 2);

    // Keep a weak handle to verify the second window's frame is dropped when closed.
    let (second_handle, weak_second) = cx.update(|cx| {
        let (handle, frame) = frame_and_handle(second_id, cx).unwrap();
        (handle.unwrap(), frame.downgrade())
    });
    cx.update(|cx| {
        let _ = second_handle.update(cx, |_, window, _| window.remove_window());
    });
    cx.run_until_parked();

    assert_eq!(cx.update(|cx| count(cx)), 1);
    assert!(!cx.update(|cx| is_quitting(cx)), "closing a non-last window does not quit");
    assert_eq!(h.ext_apis.borrow()[1].close_count(), 1, "second window's extension helper closed");
    assert_eq!(h.ext_apis.borrow()[0].close_count(), 0, "first window's extension helper stays open");
    assert!(
        h.store.read_with(cx, |s, _| s.state.windows().collect::<Vec<_>>()) == vec![WindowId(0)],
        "store closed window 1"
    );
    assert!(weak_second.upgrade().is_none(), "closed window's frame must not leak");

    // Closing the last window initiates quit.
    let first_handle = cx.update(|cx| frame_and_handle(WindowId(0), cx).unwrap().0.unwrap());
    cx.update(|cx| {
        let _ = first_handle.update(cx, |_, window, _| window.remove_window());
    });
    cx.run_until_parked();
    assert!(cx.update(|cx| is_quitting(cx)), "closing the last window quits");
}

#[gpui::test]
fn actions_reach_the_active_window_and_close_tab_does_not_close_windows(cx: &mut TestAppContext) {
    let a = TempFolder::new("win-act-a", &[("a.rs", "fn a() {}\n")]);
    let b = TempFolder::new("win-act-b", &[("b.rs", "fn b() {}\n")]);
    let c = TempFolder::new("win-act-c", &[("c.rs", "fn c() {}\n")]);
    let h = setup(state_with(&[a.path(), b.path()]), None, cx);
    cx.update(|cx| {
        recent_folders::write(&[a.path().to_owned(), b.path().to_owned(), c.path().to_owned()], cx);
    });
    let second_id = cx.update(|cx| open(Some(b.path().to_owned()), cx)).unwrap();
    cx.run_until_parked();
    let (h0, f0) = cx.update(|cx| frame_and_handle(WindowId(0), cx).unwrap());
    let (h1, f1) = cx.update(|cx| frame_and_handle(second_id, cx).unwrap());

    // Activate window 1 and dispatch ShowSearch -> affects window 1 only.
    cx.update(|cx| {
        let _ = h1.unwrap().update(cx, |_, w, _| w.activate_window());
    });
    cx.run_until_parked();
    cx.update(|cx| cx.dispatch_action(&ShowSearch));
    cx.run_until_parked();
    assert_eq!(f1.read_with(cx, |f, _| f.side.clone()), Some(SideView::Search));
    assert_eq!(f0.read_with(cx, |f, _| f.side.clone()), None);

    // Activate window 0 and dispatch TogglePanel -> affects window 0 only.
    cx.update(|cx| {
        let _ = h0.unwrap().update(cx, |_, w, _| w.activate_window());
    });
    cx.run_until_parked();
    cx.update(|cx| cx.dispatch_action(&TogglePanel));
    cx.run_until_parked();
    assert!(f0.read_with(cx, |f, _| f.panel_open));
    assert!(!f1.read_with(cx, |f, _| f.panel_open));

    // CloseTab with nothing open must not close windows.
    f0.update(cx, |f, cx| f.close("claude:s0", cx));
    cx.run_until_parked();
    cx.update(|cx| cx.dispatch_action(&CloseTab));
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| count(cx)), 2);

    // NewWindow action opens a third folderless window.
    cx.update(|cx| cx.dispatch_action(&NewWindow));
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| count(cx)), 3);
    let third_id = cx.update(|cx| current(cx).unwrap().2);
    assert_eq!(h.store.read_with(cx, |s, _| s.state.workspace_of(third_id).map(str::to_owned)), None);

    // ToggleSide on window 1 again after focusing it.
    cx.update(|cx| {
        let _ = h1.unwrap().update(cx, |_, w, _| w.activate_window());
    });
    cx.run_until_parked();
    cx.update(|cx| cx.dispatch_action(&ToggleSide));
    cx.run_until_parked();
    assert_eq!(f1.read_with(cx, |f, _| f.side.clone()), None);
}

#[gpui::test]
fn folder_state_handover_unsaved_prompt_and_history_on_close(cx: &mut TestAppContext) {
    let a = TempFolder::new("win-ho-a", &[("a.rs", "fn a() {}\n")]);
    let b = TempFolder::new("win-ho-b", &[("b.rs", "fn b() {}\n")]);
    let c = TempFolder::new("win-ho-c", &[("c.rs", "fn c() {}\n")]);
    let h = setup(state_with(&[a.path(), b.path(), c.path()]), None, cx);
    let second_id = cx.update(|cx| open(Some(b.path().to_owned()), cx)).unwrap();
    cx.run_until_parked();
    let f0 = h.first.clone();
    let (h1, f1) = cx.update(|cx| frame_and_handle(second_id, cx).unwrap());

    // Open a file, split layout, and record an edit history entry in folder A on window 0.
    f0.update(cx, |f, cx| {
        f.code.update(cx, |code, cx| {
            code.open(Doc::file("a.rs"), None, cx);
            code.saved(a.path(), "a.rs", 2, 0, cx);
        });
        f.set_wide(true, cx);
        f.set_pane_size(gpui::size(gpui::px(1200.), gpui::px(800.)), cx);
        f.split_active(Zone::Right, cx);
    });
    cx.run_until_parked();
    assert_eq!(f0.read_with(cx, |f, cx| f.history.read(cx).entries_of(a.path()).len()), 1);

    // Switch window 0 to folder C -> folder A becomes dormant in window 0.
    f0.update(cx, |f, cx| f.select_folder(c.path().to_owned(), cx));
    cx.run_until_parked();
    assert_eq!(f0.read_with(cx, |f, cx| f.open_folder(cx).map(str::to_owned)), Some(c.path().to_owned()));

    // Window 1 selects folder A -> takes over A's docs, layout, and history from window 0.
    f1.update(cx, |f, cx| f.select_folder(a.path().to_owned(), cx));
    cx.run_until_parked();
    assert_eq!(f1.read_with(cx, |f, cx| f.open_folder(cx).map(str::to_owned)), Some(a.path().to_owned()));
    assert!(f1.read_with(cx, |f, cx| f.code.read(cx).folder_files(a.path()).contains(&"a.rs".to_owned())));
    assert_eq!(f1.read_with(cx, |f, cx| f.history.read(cx).entries_of(a.path()).len()), 1);
    assert!(!f0.read_with(cx, |f, cx| f.has_folder_state(a.path(), cx)), "window 0 gave up A's state");

    // Mark a.rs dirty in window 1, switch window 1 back to B (so A is dormant with an unsaved file in window 1).
    f1.update(cx, |f, cx| {
        f.code.update(cx, |code, cx| code.set_dirty(a.path(), &Doc::file("a.rs"), true, cx));
        f.select_folder(b.path().to_owned(), cx);
    });
    cx.run_until_parked();

    // Window 0 tries to select folder A -> asks with unsaved dialog instead of switching immediately.
    f0.update(cx, |f, cx| f.select_folder(a.path().to_owned(), cx));
    cx.run_until_parked();
    let h0 = cx.update(|cx| frame_and_handle(WindowId(0), cx).unwrap().0.unwrap());
    assert!(cx.update(|cx| h0.update(cx, |_, w, cx| w.has_active_dialog(cx)).unwrap()));
    assert_eq!(
        f0.read_with(cx, |f, cx| f.open_folder(cx).map(str::to_owned)),
        Some(c.path().to_owned()),
        "did not switch while unsaved dialog is open"
    );

    // Dismiss the dialog (escape), then record an entry in B on window 1 and close window 1 ->
    // window 0 receives B's history entry immediately without waiting for the 1 s timer.
    cx.update(|cx| {
        let _ = h0.update(cx, |_, w, cx| w.dispatch_keystroke(gpui::Keystroke::parse("escape").unwrap(), cx));
    });
    cx.run_until_parked();
    assert!(!f0.read_with(cx, |f, _| f.asking));
    f1.update(cx, |f, cx| {
        f.code.update(cx, |code, cx| code.saved(b.path(), "b.rs", 3, 1, cx));
        // A tab of an extension, which knows its title and params as long as it runs.
        f.ext_host.update(cx, |host, _| host.restore_tab_meta("db", "query", "1", Some("Orders".into()), json!({ "table": "orders" })));
        f.code.update(cx, |code, cx| code.open(Doc::ext_view("db", "query", "1"), None, cx));
    });
    cx.run_until_parked();
    cx.update(|cx| {
        let _ = h1.unwrap().update(cx, |_, w, _| w.remove_window());
    });
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| count(cx)), 1);
    let saved = f0.read_with(cx, |f, cx| f.snapshot(cx));
    let tab = &saved.ext_tabs[b.path()][0];
    assert_eq!((tab.title.as_deref(), &tab.params), (Some("Orders"), &json!({ "table": "orders" })));
    f0.update(cx, |f, cx| f.select_folder(b.path().to_owned(), cx));
    cx.run_until_parked();
    assert_eq!(
        f0.read_with(cx, |f, cx| f.history.read(cx).entries_of(b.path()).len()),
        1,
        "history entry from closed window survived immediate reopen elsewhere"
    );
}

#[gpui::test]
fn restore_windows_skips_missing_and_focuses_active(cx: &mut TestAppContext) {
    let a = TempFolder::new("win-rest-a", &[("a.rs", "")]);
    let b = TempFolder::new("win-rest-b", &[("b.rs", "")]);
    let missing = format!("{}/does-not-exist-anywhere", a.path());
    let dir = std::env::temp_dir().join(format!("baton-win-restore-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let writer = Writer::new(dir.join("shell.json"));
    let h = setup(state_with(&[a.path(), b.path()]), Some(writer), cx);

    let extra = vec![
        SavedWindow { folder: Some(missing), ..SavedWindow::default() },
        SavedWindow {
            folder: Some(b.path().to_owned()),
            active: true,
            side: Some(SideView::Git),
            ..SavedWindow::default()
        },
    ];
    cx.update(|cx| restore_windows(Some(a.path().to_owned()), extra, cx));
    cx.run_until_parked();

    assert_eq!(cx.update(|cx| count(cx)), 2, "missing folder window skipped");
    let (_, active_frame, active_id) = cx.update(|cx| current(cx).unwrap());
    assert_ne!(active_id, WindowId(0), "second window with active=true is focused");
    assert_eq!(active_frame.read_with(cx, |f, cx| f.open_folder(cx).map(str::to_owned)), Some(b.path().to_owned()));
    assert_eq!(active_frame.read_with(cx, |f, _| f.side.clone()), Some(SideView::Git));
    assert_eq!(h.first.read_with(cx, |f, cx| f.open_folder(cx).map(str::to_owned)), Some(a.path().to_owned()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn background_extensions_run_only_in_lowest_window_and_take_over_on_close(cx: &mut TestAppContext) {
    let a = TempFolder::new("win-bg-a", &[("a.rs", "")]);
    let b = TempFolder::new("win-bg-b", &[("b.rs", "")]);
    let h = setup(state_with(&[a.path(), b.path()]), None, cx);

    // Connect ExtensionsStore with a background-permitted extension.
    let ext_api = Rc::new(FakeExtensionsApi::default());
    *ext_api.installed.borrow_mut() = vec![bg_extension("bg-one")];
    let extensions = h.first.read_with(cx, |f, _| f.extensions.clone());
    extensions.update(cx, |store, cx| store.connect(ext_api, cx));
    cx.run_until_parked();

    // Open a second window before the startup delay fires.
    let _second = cx.update(|cx| open(Some(b.path().to_owned()), cx)).unwrap();
    cx.run_until_parked();

    // Advance past BACKGROUND_DELAY -> only window 0 starts `bg-one`.
    cx.executor().advance_clock(BACKGROUND_DELAY + Duration::from_millis(100));
    cx.run_until_parked();
    assert_eq!(h.ext_apis.borrow()[0].start_count("bg-one"), 1, "lowest window starts background ext");
    assert_eq!(h.ext_apis.borrow()[1].start_count("bg-one"), 0, "other windows do not auto-start");

    // Close window 0 -> window 1 becomes lowest and takes over immediately.
    let h0 = cx.update(|cx| frame_and_handle(WindowId(0), cx).unwrap().0.unwrap());
    cx.update(|cx| {
        let _ = h0.update(cx, |_, w, _| w.remove_window());
    });
    cx.run_until_parked();
    assert_eq!(h.ext_apis.borrow()[0].close_count(), 1);
    assert_eq!(h.ext_apis.borrow()[1].start_count("bg-one"), 1, "next lowest window takes over background ext");
}

#[gpui::test]
fn notification_click_targets_window_of_chat_or_current(cx: &mut TestAppContext) {
    let a = TempFolder::new("win-noti-a", &[("a.rs", "")]);
    let b = TempFolder::new("win-noti-b", &[("b.rs", "")]);
    let c = TempFolder::new("win-noti-c", &[("c.rs", "")]);
    let mut state = state_with(&[a.path(), b.path(), c.path()]);
    state.sessions.push(session("claude:a2", a.path(), 50));
    let h = setup(state, None, cx);
    let second_id = cx.update(|cx| open(Some(b.path().to_owned()), cx)).unwrap();
    cx.run_until_parked();

    // Focus window 1 (showing B), then simulate clicking a notification for a chat in folder A.
    let (h1, f1) = cx.update(|cx| frame_and_handle(second_id, cx).unwrap());
    cx.update(|cx| {
        let _ = h1.unwrap().update(cx, |_, w, _| w.activate_window());
    });
    cx.run_until_parked();
    cx.simulate_system_notification_response(SystemNotificationResponse { tag: "claude:a2".into(), action_id: None });
    cx.run_until_parked();

    assert_eq!(h.first.read_with(cx, |f, cx| f.active_chat(cx).map(str::to_owned)), Some("claude:a2".into()));
    assert_eq!(f1.read_with(cx, |f, cx| f.open_folder(cx).map(str::to_owned)), Some(b.path().to_owned()));

    // Clicking a notification for a chat in folder C (no window shows C) opens it in the current window.
    cx.simulate_system_notification_response(SystemNotificationResponse { tag: "claude:s2".into(), action_id: None });
    cx.run_until_parked();
    assert_eq!(h.store.read_with(cx, |s, _| s.state.window_of(c.path())), Some(WindowId(0)));
}

#[gpui::test]
fn update_dialog_opens_only_in_current_window_and_quit_asks_once(cx: &mut TestAppContext) {
    let a = TempFolder::new("win-upd-a", &[("a.rs", "")]);
    let b = TempFolder::new("win-upd-b", &[("b.rs", "")]);
    let _h = setup(state_with(&[a.path(), b.path()]), None, cx);
    let second_id = cx.update(|cx| open(Some(b.path().to_owned()), cx)).unwrap();
    cx.run_until_parked();
    let (h0, f0) = cx.update(|cx| frame_and_handle(WindowId(0), cx).unwrap());
    let (h1, f1) = cx.update(|cx| frame_and_handle(second_id, cx).unwrap());

    // Make one file dirty in each window.
    f0.update(cx, |f, cx| {
        f.code.update(cx, |code, cx| {
            code.open(Doc::file("a.rs"), None, cx);
            code.set_dirty(a.path(), &Doc::file("a.rs"), true, cx);
        });
    });
    f1.update(cx, |f, cx| {
        f.code.update(cx, |code, cx| {
            code.open(Doc::file("b.rs"), None, cx);
            code.set_dirty(b.path(), &Doc::file("b.rs"), true, cx);
        });
    });
    cx.run_until_parked();

    // Focus window 1 and emit UpdateEvent::Downloaded -> dialog opens ONLY in window 1.
    cx.update(|cx| {
        let _ = h1.unwrap().update(cx, |_, w, _| w.activate_window());
    });
    cx.run_until_parked();
    let updates: Entity<Updates> = f0.read_with(cx, |f, _| f.updates.clone());
    updates.update(cx, |_, cx| cx.emit(UpdateEvent::Downloaded));
    cx.run_until_parked();

    let d0 = cx.update(|cx| h0.unwrap().update(cx, |_, w, cx| w.has_active_dialog(cx)).unwrap());
    let d1 = cx.update(|cx| h1.unwrap().update(cx, |_, w, cx| w.has_active_dialog(cx)).unwrap());
    assert!(!d0 && d1, "update dialog opens only in the current window");

    // `at_stake` reports unsaved files from BOTH windows.
    let stake = cx.update(|cx| crate::update::at_stake(&f1, cx)).unwrap();
    assert!(stake.contains("a.rs") && stake.contains("b.rs"), "got: {stake}");

    // Dismiss the update dialog with Escape, then Quit -> asks ONCE in the current window.
    cx.update(|cx| {
        let _ = h1.unwrap().update(cx, |_, w, cx| w.dispatch_keystroke(gpui::Keystroke::parse("escape").unwrap(), cx));
    });
    cx.run_until_parked();
    assert!(!f1.read_with(cx, |f, _| f.asking));
    cx.update(|cx| cx.dispatch_action(&Quit));
    cx.run_until_parked();
    let d0 = cx.update(|cx| h0.unwrap().update(cx, |_, w, cx| w.has_active_dialog(cx)).unwrap());
    let d1 = cx.update(|cx| h1.unwrap().update(cx, |_, w, cx| w.has_active_dialog(cx)).unwrap());
    assert!(!d0 && d1, "quit asks once in the current window");
}

#[gpui::test]
fn removing_folder_shown_by_other_window_and_visibility_across_windows(cx: &mut TestAppContext) {
    let a = TempFolder::new("win-rem-a", &[("a.rs", "")]);
    let b = TempFolder::new("win-rem-b", &[("b.rs", "")]);
    let c = TempFolder::new("win-rem-c", &[("c.rs", "")]);
    let h = setup(state_with(&[a.path(), b.path(), c.path()]), None, cx);
    let second_id = cx.update(|cx| open(Some(b.path().to_owned()), cx)).unwrap();
    cx.run_until_parked();
    let f1 = cx.update(|cx| frame_of(second_id, cx).unwrap());

    // Removing folder B from window 0 moves window 1 to the remaining free folder C.
    h.first.update(cx, |f, cx| f.remove_folder(b.path().to_owned(), cx));
    cx.run_until_parked();
    assert_eq!(f1.read_with(cx, |f, cx| f.open_folder(cx).map(str::to_owned)), Some(c.path().to_owned()));

    // Visibility: hiding window 1 while window 0 is visible keeps ExtensionsStore polling; hiding both stops it.
    let ext_api = Rc::new(FakeExtensionsApi::default());
    let mut dev = bg_extension("dev-one");
    dev.source = format!("dev:{}", a.path());
    *ext_api.installed.borrow_mut() = vec![dev];
    let extensions = h.first.read_with(cx, |f, _| f.extensions.clone());
    extensions.update(cx, |store, cx| store.connect(ext_api, cx));
    cx.run_until_parked();
    assert!(extensions.read_with(cx, |e, _| e.is_polling_dev()));

    cx.update(|cx| set_visible(second_id, false, &extensions, cx));
    assert!(extensions.read_with(cx, |e, _| e.is_polling_dev()), "window 0 is still visible");
    cx.update(|cx| set_visible(WindowId(0), false, &extensions, cx));
    assert!(!extensions.read_with(cx, |e, _| e.is_polling_dev()), "no window is visible");
    cx.update(|cx| set_visible(second_id, true, &extensions, cx));
    assert!(extensions.read_with(cx, |e, _| e.is_polling_dev()), "window 1 became visible again");
}
