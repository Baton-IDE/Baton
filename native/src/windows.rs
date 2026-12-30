//! Open windows of the app: each shows its own folder (at most one window per folder), with its own
//! [`Frame`] and extension helper process, while sharing the store, terminals, extensions catalog,
//! language servers and updater.

use std::{cell::RefCell, collections::HashSet, future::Future, rc::Rc};

use baton_bridge::ExtReceiver;
use baton_model::WindowId;
use gpui::{AnyWindowHandle, App, AppContext as _, Entity, Global, Subscription, Window, WindowBounds};

use crate::{
    edition,
    ext_host::ExtHostApi,
    extensions_store::ExtensionsStore,
    import_offer,
    lsp,
    recent_folders,
    shell,
    shell_frame::{Frame, Problem},
    shell_menu,
    shell_menus,
    shell_saved::{self, Saved, SavedWindow, Writer},
    shell_tabs::base_name,
    store::Store,
    theme,
};

/// Creates a fresh extension host backend and optional event stream for a window.
pub type ExtMaker = Rc<dyn Fn() -> (Rc<dyn ExtHostApi>, Option<ExtReceiver>)>;

struct WindowEntry {
    id: WindowId,
    handle: Option<AnyWindowHandle>,
    frame: Entity<Frame>,
    visible: bool,
    _history_lsp: Option<Subscription>,
    _menu_sub: Subscription,
}

/// Global registry of all open windows and what is needed to open more.
pub struct Windows {
    entries: Vec<WindowEntry>,
    store: Entity<Store>,
    ext_maker: Option<ExtMaker>,
    writer: Option<Writer>,
    show_menu_bar: bool,
    last_focused: Option<WindowId>,
    quitting: bool,
    import_offer_started: bool,
}

impl Global for Windows {}

/// Native window title for task switchers: `<folder> — <APP_NAME>`, or `<APP_NAME>` without one.
pub fn window_title(folder: Option<&str>) -> String {
    match folder {
        Some(folder) => format!("{} — {}", base_name(folder), edition::APP_NAME),
        None => edition::APP_NAME.to_owned(),
    }
}

/// Installs the global [`Windows`] registry before the first window opens.
pub fn install(
    store: Entity<Store>,
    ext_maker: Option<ExtMaker>,
    writer: Option<Writer>,
    show_menu_bar: bool,
    cx: &mut App,
) {
    cx.set_global(Windows {
        entries: Vec::new(),
        store,
        ext_maker,
        writer,
        show_menu_bar,
        last_focused: None,
        quitting: false,
        import_offer_started: false,
    });
}

/// Connects a frame's extension host using the configured [`ExtMaker`], if any.
/// Only the lowest open window is allowed to auto-start `background` extensions.
pub fn connect_ext_host(frame: &Entity<Frame>, cx: &mut App) {
    let window_id = frame.read(cx).window;
    let is_lowest = cx
        .try_global::<Windows>()
        .is_none_or(|w| w.entries.first().is_none_or(|first| window_id <= first.id));
    let ext_host = frame.read(cx).ext_host.clone();
    ext_host.update(cx, |host, cx| host.set_background_owner(is_lowest, false, cx));
    let maker = cx.try_global::<Windows>().and_then(|w| w.ext_maker.clone());
    let Some(maker) = maker else { return };
    let (api, events) = maker();
    let work = frame.read(cx).code.read(cx).work.clone();
    ext_host.update(cx, |host, cx| host.connect(api, work, events, cx));
}

fn sync_background_owner(takeover: bool, cx: &mut App) {
    let hosts: Vec<(bool, Entity<crate::ext_host::ExtHost>)> = cx
        .try_global::<Windows>()
        .map(|w| {
            let lowest = w.entries.first().map(|e| e.id);
            w.entries
                .iter()
                .map(|e| (Some(e.id) == lowest, e.frame.read(cx).ext_host.clone()))
                .collect()
        })
        .unwrap_or_default();
    for (is_owner, host) in hosts {
        host.update(cx, |host, cx| host.set_background_owner(is_owner, is_owner && takeover, cx));
    }
}

/// The `index`-th open window (0-based, ordered by `WindowId`), for development scripts.
#[cfg(feature = "snapshot")]
pub fn nth(index: usize, cx: &App) -> Option<(AnyWindowHandle, Entity<Frame>)> {
    let entry = cx.try_global::<Windows>()?.entries.get(index)?;
    Some((entry.handle?, entry.frame.clone()))
}

/// Opens the GPUI window for `frame` using the shared window setup, registers it in [`Windows`],
/// and runs `after_open` once the window is created (used by the first window for startup tasks).
pub fn open_first(
    frame: Entity<Frame>,
    saved_bounds: Option<WindowBounds>,
    cx: &mut App,
    after_open: impl FnOnce(&Entity<Frame>, &mut Window, &mut App) + 'static,
) {
    let bounds = shell_saved::window_bounds(saved_bounds, cx);
    open_gpui_window(frame, bounds, false, Some(Box::new(after_open)), cx);
}

/// Opens a window showing `folder` (or a folderless window when `None`).
/// If another open window already shows `folder`, brings that window forward instead.
/// If another frame holds dormant state for `folder` with unsaved files, asks before opening.
pub fn open(folder: Option<String>, cx: &mut App) -> Option<WindowId> {
    if let Some(ref path) = folder {
        if let Some(existing) = window_showing(path, cx) {
            activate_window(existing, cx);
            return Some(existing);
        }
        if let Some((holder, unsaved)) = dormant_holder_any(path, cx)
            && !unsaved.is_empty()
        {
            let Some((Some(handle), asking_frame, _)) = current(cx) else { return None };
            let path = path.clone();
            let _ = handle.update(cx, |_, window, cx| {
                let path = path.clone();
                let holder = holder.clone();
                shell_menu::confirm_discard(&asking_frame, &unsaved, window, cx, move |cx| {
                    let state = holder.update(cx, |f, cx| f.take_folder_state(&path, cx));
                    let current_bounds = cx.try_global::<Windows>().and_then(|w| current_window_bounds(w, cx));
                    let bounds = shell_saved::offset_window_bounds(current_bounds, cx);
                    if let Some(id) = open_new(Some(path.clone()), Saved::default(), bounds, true, cx)
                        && let Some(state) = state
                        && let Some(frame) = frame_of(id, cx)
                    {
                        frame.update(cx, |f, cx| f.adopt_folder_state(path.clone(), state, cx));
                    }
                });
            });
            return None;
        }
    }
    let taken = folder.as_deref().and_then(|path| {
        let (holder, _) = dormant_holder_any(path, cx)?;
        let state = holder.update(cx, |f, cx| f.take_folder_state(path, cx))?;
        Some((path.to_owned(), state))
    });
    let current_bounds = cx.try_global::<Windows>().and_then(|w| current_window_bounds(w, cx));
    let bounds = shell_saved::offset_window_bounds(current_bounds, cx);
    let id = open_new(folder, Saved::default(), bounds, true, cx)?;
    if let Some((path, state)) = taken
        && let Some(frame) = frame_of(id, cx)
    {
        frame.update(cx, |f, cx| f.adopt_folder_state(path, state, cx));
    }
    Some(id)
}

/// Opens a recent folder in a new window after verifying it still exists on disk.
/// If another window already shows it, brings that window forward instead.
pub fn open_recent(path: String, reporter: &Entity<Frame>, cx: &mut App) {
    if let Some(existing) = window_showing(&path, cx) {
        activate_window(existing, cx);
        return;
    }
    let known = cx
        .try_global::<Windows>()
        .and_then(|w| {
            w.store
                .read(cx)
                .state
                .workspaces
                .iter()
                .find(|ws| recent_folders::same_folder(ws, &path))
                .cloned()
        });
    if let Some(known) = known {
        open(Some(known), cx);
        return;
    }
    let reporter = reporter.downgrade();
    let check = path.clone();
    cx.spawn(async move |cx| {
        let exists = cx.background_spawn(async move { std::path::Path::new(&check).is_dir() }).await;
        cx.update(|cx| {
            if !exists {
                recent_folders::remove(&path, cx);
                let _ = reporter.update(cx, |_, cx| cx.emit(Problem(t!("Folder not found: {path}", path))));
                return;
            }
            open(Some(path), cx);
        });
    })
    .detach();
}

/// Starts `ImportOffer` on every open window (and any opened later).
pub fn start_import_offers(cx: &mut App) {
    if !cx.has_global::<Windows>() {
        return;
    }
    cx.global_mut::<Windows>().import_offer_started = true;
    let frames: Vec<Entity<Frame>> = cx.global::<Windows>().entries.iter().map(|e| e.frame.clone()).collect();
    for frame in frames {
        import_offer::start_one(&frame, cx);
    }
}

/// All open conversation tab keys across every open window (falling back to `frame` when [`Windows`] isn't installed).
pub fn all_open_keys(fallback: &Entity<Frame>, cx: &App) -> HashSet<String> {
    let Some(windows) = cx.try_global::<Windows>() else {
        return fallback.read(cx).tabs.open_keys().cloned().collect();
    };
    windows
        .entries
        .iter()
        .flat_map(|entry| entry.frame.read(cx).tabs.open_keys().cloned().collect::<Vec<_>>())
        .collect()
}
/// Restores saved windows from `shell.json` after the first window has opened.
/// Windows whose folder no longer exists on disk are skipped; the last focused window is brought forward.
pub fn restore_windows(first_folder: Option<String>, extra: Vec<SavedWindow>, cx: &mut App) {
    if extra.is_empty() && first_folder.is_none() {
        return;
    }
    let writer = cx.try_global::<Windows>().and_then(|w| w.writer.clone());
    if !extra.is_empty()
        && let Some(ref writer) = writer
    {
        writer.set_paused(true, cx);
    }
    let extra_folders: Vec<Option<String>> = extra.iter().map(|win| win.folder.clone()).collect();
    cx.spawn(async move |cx| {
        let (first_ok, ok_list): (Option<String>, Vec<bool>) = cx
            .background_spawn(async move {
                let first_ok = first_folder.filter(|path| std::path::Path::new(path).is_dir());
                let ok_list = extra_folders
                    .into_iter()
                    .map(|folder| folder.as_deref().is_none_or(|path| std::path::Path::new(path).is_dir()))
                    .collect();
                (first_ok, ok_list)
            })
            .await;
        cx.update(|cx| {
            if is_quitting(cx) || !cx.has_global::<Windows>() {
                return;
            }
            let store = cx.global::<Windows>().store.clone();
            if let Some(first_path) = first_ok
                && !store
                    .read(cx)
                    .state
                    .workspace_of(WindowId::default())
                    .is_some_and(|cur| recent_folders::same_folder(cur, &first_path))
                && window_showing(&first_path, cx).is_none()
            {
                store.update(cx, |store, cx| store.open_workspace(WindowId::default(), first_path, cx));
            }
            let mut active = None;
            for (win, ok) in extra.into_iter().zip(ok_list) {
                if !ok {
                    continue;
                }
                if let Some(ref folder) = win.folder
                    && window_showing(folder, cx).is_some()
                {
                    continue;
                }
                let want_active = win.active;
                let saved = Saved::from_window(&win);
                let bounds = shell_saved::window_bounds(win.window, cx);
                let taken = win.folder.as_deref().and_then(|path| {
                    let (holder, _) = dormant_holder_any(path, cx)?;
                    let state = holder.update(cx, |f, cx| f.take_folder_state(path, cx))?;
                    Some((path.to_owned(), state))
                });
                if let Some(id) = open_new(win.folder, saved, bounds, false, cx) {
                    if let Some((path, state)) = taken
                        && let Some(frame) = frame_of(id, cx)
                    {
                        frame.update(cx, |f, cx| f.adopt_folder_state(path, state, cx));
                    }
                    if want_active {
                        active = Some(id);
                    }
                }
            }
            let focus = active.unwrap_or(WindowId::default());
            if cx.has_global::<Windows>() {
                cx.global_mut::<Windows>().last_focused = Some(focus);
            }
            store.update(cx, |store, cx| store.focus_window(focus, cx));
            if let Some(ref writer) = writer {
                writer.set_focused(focus, cx);
                writer.set_paused(false, cx);
            }
            activate_window(focus, cx);
        });
    })
    .detach();
}

fn open_new(
    folder: Option<String>,
    saved: Saved,
    bounds: WindowBounds,
    activate: bool,
    cx: &mut App,
) -> Option<WindowId> {
    let (store, shared, writer) = {
        let windows = cx.try_global::<Windows>()?;
        let shared = windows.entries.first().map(|e| e.frame.clone())?;
        (windows.store.clone(), shared, windows.writer.clone())
    };
    let window_id = store.update(cx, |store, cx| store.open_window(folder, cx));
    let frame = cx.new(|cx| Frame::for_window(window_id, &shared, saved, writer, cx));
    // Kept even if the window is never moved, so that it opens in the same place next time.
    frame.update(cx, |frame, cx| frame.window_moved(bounds, cx));
    if cx.try_global::<Windows>().is_some_and(|w| w.import_offer_started) {
        import_offer::start_one(&frame, cx);
    }
    connect_ext_host(&frame, cx);
    open_gpui_window(frame, bounds, activate, None, cx);
    Some(window_id)
}

type AfterOpen = Box<dyn FnOnce(&Entity<Frame>, &mut Window, &mut App)>;

fn open_gpui_window(
    frame: Entity<Frame>,
    bounds: WindowBounds,
    activate: bool,
    after_open: Option<AfterOpen>,
    cx: &mut App,
) {
    let show_menu_bar = cx.try_global::<Windows>().map_or_else(crate::shell_menus::has_menu_bar, |w| w.show_menu_bar);
    let title = window_title(frame.read(cx).open_folder(cx));
    let options = shell::window_options(bounds, title, cx);
    let window_id = frame.read(cx).window;
    let history = frame.read(cx).history.clone();
    let history_lsp = lsp::watch_history(&history, cx);
    let menu_sub = cx.observe(&frame, |_, cx| shell_menus::sync_current(cx));
    if cx.has_global::<Windows>() {
        let windows = cx.global_mut::<Windows>();
        windows.entries.push(WindowEntry {
            id: window_id,
            handle: None,
            frame: frame.clone(),
            visible: true,
            _history_lsp: history_lsp,
            _menu_sub: menu_sub,
        });
        windows.entries.sort_by_key(|entry| entry.id);
        if windows.last_focused.is_none() || activate {
            windows.last_focused = Some(window_id);
        }
    }
    shell_menus::sync_current(cx);
    let opening = cx.open_window(options, move |window, cx| {
        let handle = window.window_handle();
        if cx.has_global::<Windows>()
            && let Some(entry) = cx.global_mut::<Windows>().entries.iter_mut().find(|e| e.id == window_id)
        {
            entry.handle = Some(handle);
        }
        theme::apply(window, cx);
        window.observe_window_appearance(theme::apply).detach();
        if let Some(after) = after_open {
            after(&frame, window, cx);
        }
        if activate {
            window.activate_window();
        }
        shell::root(frame, show_menu_bar, window, cx)
    });
    cx.spawn(async move |cx| {
        if let Err(error) = opening.await {
            eprintln!("Couldn't open window: {error}");
            cx.update(|cx| {
                if cx.has_global::<Windows>() {
                    let windows = cx.global_mut::<Windows>();
                    windows.entries.retain(|entry| entry.id != window_id);
                    let store = windows.store.clone();
                    store.update(cx, |store, cx| store.close_window(window_id, cx));
                }
            });
        }
    })
    .detach();
}

fn current_window_bounds(windows: &Windows, cx: &App) -> Option<WindowBounds> {
    let entry = current_entry(windows, cx)?;
    entry.frame.read(cx).bounds()
}

fn current_entry<'a>(windows: &'a Windows, cx: &App) -> Option<&'a WindowEntry> {
    if let Some(active) = cx.active_window()
        && let Some(entry) = windows.entries.iter().find(|entry| entry.handle == Some(active))
    {
        return Some(entry);
    }
    if let Some(last) = windows.last_focused
        && let Some(entry) = windows.entries.iter().find(|entry| entry.id == last)
    {
        return Some(entry);
    }
    windows.entries.first()
}

/// The active window, or else the one focused last.
pub fn current(cx: &App) -> Option<(Option<AnyWindowHandle>, Entity<Frame>, WindowId)> {
    let windows = cx.try_global::<Windows>()?;
    let entry = current_entry(windows, cx)?;
    Some((entry.handle, entry.frame.clone(), entry.id))
}

/// Whether `id` is the current window (always true when [`Windows`] isn't installed, e.g. in single-window tests).
pub fn is_current(id: WindowId, cx: &App) -> bool {
    current(cx).is_none_or(|(_, _, cur)| cur == id)
}

/// Called by `Shell` when its window becomes active.
pub fn on_activate(id: WindowId, store: &Entity<Store>, cx: &mut App) {
    let writer = if cx.has_global::<Windows>() {
        let windows = cx.global_mut::<Windows>();
        windows.last_focused = Some(id);
        windows.writer.clone()
    } else {
        None
    };
    store.update(cx, |store, cx| store.focus_window(id, cx));
    if let Some(writer) = writer {
        writer.set_focused(id, cx);
    }
    shell_menus::sync_current(cx);
}

/// Updates `ExtensionsStore` visibility to true iff any open window is visible.
pub fn set_visible(id: WindowId, visible: bool, extensions: &Entity<ExtensionsStore>, cx: &mut App) {
    let any = if cx.has_global::<Windows>() {
        let windows = cx.global_mut::<Windows>();
        if let Some(entry) = windows.entries.iter_mut().find(|entry| entry.id == id) {
            entry.visible = visible;
        }
        windows.entries.iter().any(|entry| entry.visible)
    } else {
        visible
    };
    extensions.update(cx, |extensions, cx| extensions.set_window_visible(any, cx));
}

/// Returns the open window currently showing `folder` (comparing normalized paths), if any.
pub fn window_showing(folder: &str, cx: &App) -> Option<WindowId> {
    let windows = cx.try_global::<Windows>()?;
    let state = &windows.store.read(cx).state;
    windows.entries.iter().find_map(|entry| {
        state
            .workspace_of(entry.id)
            .filter(|shown| recent_folders::same_folder(shown, folder))
            .map(|_| entry.id)
    })
}

/// Returns another open window (not `exclude`) currently showing `folder`, if any.
pub fn other_window_showing(exclude: WindowId, folder: &str, cx: &App) -> Option<WindowId> {
    window_showing(folder, cx).filter(|&id| id != exclude)
}

/// Whether `id` is tracked as an open window.
pub fn has_window(id: WindowId, cx: &App) -> bool {
    cx.try_global::<Windows>().is_some_and(|w| w.entries.iter().any(|e| e.id == id))
}

/// Returns the frame of open window `id`, if any.
pub fn frame_of(id: WindowId, cx: &App) -> Option<Entity<Frame>> {
    cx.try_global::<Windows>()?.entries.iter().find(|e| e.id == id).map(|e| e.frame.clone())
}

/// Returns `(handle, frame)` for open window `id`, if any.
pub fn frame_and_handle(id: WindowId, cx: &App) -> Option<(Option<AnyWindowHandle>, Entity<Frame>)> {
    let entry = cx.try_global::<Windows>()?.entries.iter().find(|e| e.id == id)?;
    Some((entry.handle, entry.frame.clone()))
}

/// Returns the frame whose GPUI handle is `handle`, if tracked by [`Windows`].
pub fn frame_for_handle(handle: AnyWindowHandle, cx: &App) -> Option<Entity<Frame>> {
    cx.try_global::<Windows>()?.entries.iter().find(|e| e.handle == Some(handle)).map(|e| e.frame.clone())
}

/// Finds another frame (not `exclude`) holding dormant state for `folder`, plus any unsaved files of it there.
pub fn dormant_holder(exclude: WindowId, folder: &str, cx: &App) -> Option<(Entity<Frame>, Vec<String>)> {
    let windows = cx.try_global::<Windows>()?;
    let state = &windows.store.read(cx).state;
    for entry in &windows.entries {
        if entry.id == exclude {
            continue;
        }
        if state.workspace_of(entry.id).is_some_and(|cur| recent_folders::same_folder(cur, folder)) {
            continue;
        }
        if entry.frame.read(cx).has_folder_state(folder, cx) {
            let unsaved = shell_menu::unsaved(&entry.frame, Some(folder), cx);
            return Some((entry.frame.clone(), unsaved));
        }
    }
    None
}

fn dormant_holder_any(folder: &str, cx: &App) -> Option<(Entity<Frame>, Vec<String>)> {
    let windows = cx.try_global::<Windows>()?;
    let state = &windows.store.read(cx).state;
    for entry in &windows.entries {
        if state.workspace_of(entry.id).is_some_and(|cur| recent_folders::same_folder(cur, folder)) {
            continue;
        }
        if entry.frame.read(cx).has_folder_state(folder, cx) {
            let unsaved = shell_menu::unsaved(&entry.frame, Some(folder), cx);
            return Some((entry.frame.clone(), unsaved));
        }
    }
    None
}

/// Asks about `unsaved` files of `folder` in `holder` on `target`'s window; on confirm, hands over
/// `folder`'s state from `holder` to `target` and runs `then`.
pub fn confirm_folder_transfer(
    target: Entity<Frame>,
    holder: Entity<Frame>,
    folder: String,
    unsaved: Vec<String>,
    cx: &mut App,
    then: impl FnOnce(&Entity<Frame>, &mut App) + 'static,
) {
    let target_id = target.read(cx).window;
    let handle = frame_and_handle(target_id, cx)
        .and_then(|(h, _)| h)
        .or_else(|| current(cx).and_then(|(h, _, _)| h))
        .or_else(|| cx.windows().first().copied());
    let Some(handle) = handle else { return };
    let then = Rc::new(RefCell::new(Some(then)));
    let _ = handle.update(cx, |_, window, cx| {
        let (target_ok, holder, folder, then) = (target.clone(), holder.clone(), folder.clone(), then.clone());
        shell_menu::confirm_discard(&target, &unsaved, window, cx, move |cx| {
            if let Some(state) = holder.update(cx, |f, cx| f.take_folder_state(&folder, cx)) {
                target_ok.update(cx, |f, cx| f.adopt_folder_state(folder.clone(), state, cx));
            }
            if let Some(then) = then.borrow_mut().take() {
                then(&target_ok, cx);
            }
        });
    });
}

/// Brings window `id` forward and opens/reveals conversation `key` there.
pub fn open_chat_in(id: WindowId, key: String, item: Option<String>, cx: &mut App) {
    let Some((handle, frame)) = frame_and_handle(id, cx) else { return };
    if let Some(handle) = handle {
        let _ = handle.update(cx, |_, window, _| window.activate_window());
    }
    frame.update(cx, |frame, cx| frame.open_at(&key, item, cx));
}

/// Forgets `folder` in `code` and `history` of every open window except `exclude`.
pub fn forget_folder_except(exclude: WindowId, folder: &str, cx: &mut App) {
    let frames: Vec<Entity<Frame>> = cx
        .try_global::<Windows>()
        .map(|w| w.entries.iter().filter(|e| e.id != exclude).map(|e| e.frame.clone()).collect())
        .unwrap_or_default();
    for frame in frames {
        let (code, history) = {
            let f = frame.read(cx);
            (f.code.clone(), f.history.clone())
        };
        code.update(cx, |code, cx| code.forget(folder, cx));
        history.update(cx, |history, _| history.forget(folder));
    }
}

/// Brings the window `id` to the front.
pub fn activate_window(id: WindowId, cx: &mut App) -> bool {
    let handle = cx
        .try_global::<Windows>()
        .and_then(|w| w.entries.iter().find(|e| e.id == id).and_then(|e| e.handle));
    let Some(handle) = handle else { return false };
    let _ = handle.update(cx, |_, window, _| window.activate_window());
    true
}

/// Number of currently open windows tracked by [`Windows`].
pub fn count(cx: &App) -> usize {
    cx.try_global::<Windows>().map_or(0, |w| w.entries.len())
}

/// Whether the app is currently quitting (or restarting for an update/language change).
pub fn is_quitting(cx: &App) -> bool {
    cx.try_global::<Windows>().is_some_and(|w| w.quitting)
}

/// Marks the app as quitting so closing windows do not remove themselves from saved state.
pub fn begin_quit(cx: &mut App) {
    if cx.has_global::<Windows>() {
        let windows = cx.global_mut::<Windows>();
        windows.quitting = true;
        if let Some(ref writer) = windows.writer {
            writer.freeze();
        }
    }
}

/// Marks the app as quitting and calls `cx.quit()`.
pub fn quit_now(cx: &mut App) {
    begin_quit(cx);
    cx.quit();
}

/// Whether any open window already shows a discard/quit/restart question.
pub fn is_asking(cx: &App) -> bool {
    cx.try_global::<Windows>()
        .is_some_and(|w| w.entries.iter().any(|entry| entry.frame.read(cx).asking))
}

/// Unsaved file names across all open windows.
pub fn unsaved_all(cx: &App) -> Vec<String> {
    let Some(windows) = cx.try_global::<Windows>() else {
        return Vec::new();
    };
    windows
        .entries
        .iter()
        .flat_map(|entry| shell_menu::unsaved(&entry.frame, None, cx))
        .collect()
}

/// Unsaved file names for `folder` across all open windows.
pub fn unsaved_in_folder(folder: &str, cx: &App) -> Vec<String> {
    let Some(windows) = cx.try_global::<Windows>() else {
        return Vec::new();
    };
    windows
        .entries
        .iter()
        .flat_map(|entry| shell_menu::unsaved(&entry.frame, Some(folder), cx))
        .collect()
}

/// Handles a single window's `on_window_should_close`.
pub fn on_window_should_close(frame: &Entity<Frame>, window: &mut Window, cx: &mut App) -> bool {
    if is_quitting(cx) {
        return true;
    }
    let handle = window.window_handle();
    shell_menu::may_discard(frame, None, window, cx, move |cx| {
        if count(cx) <= 1 {
            quit_now(cx);
        } else {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    })
}

/// Called from `cx.on_window_closed`: closes a non-last window cleanly, or quits when the last one closes.
pub fn on_window_closed(cx: &mut App) {
    if !cx.has_global::<Windows>() {
        if cx.windows().is_empty() {
            cx.quit();
        }
        return;
    }
    if is_quitting(cx) {
        // Still here if an installer that was to end the app has failed.
        if cx.windows().is_empty() {
            cx.quit();
        }
        return;
    }
    let open: HashSet<AnyWindowHandle> = cx.windows().into_iter().collect();
    let closed_ids: Vec<WindowId> = cx
        .global::<Windows>()
        .entries
        .iter()
        .filter(|entry| entry.handle.is_some_and(|h| !open.contains(&h)))
        .map(|entry| entry.id)
        .collect();
    if closed_ids.is_empty() {
        if open.is_empty() {
            quit_now(cx);
        }
        return;
    }
    if cx.global::<Windows>().entries.len() <= closed_ids.len() {
        // The last open window closed: keep its saved state and quit the app.
        quit_now(cx);
        return;
    }
    let prev_lowest = cx.global::<Windows>().entries.first().map(|e| e.id);
    let mut removed = Vec::new();
    {
        let windows = cx.global_mut::<Windows>();
        let mut i = 0;
        while i < windows.entries.len() {
            if closed_ids.contains(&windows.entries[i].id) {
                removed.push(windows.entries.remove(i));
            } else {
                i += 1;
            }
        }
        if windows.last_focused.is_some_and(|id| closed_ids.contains(&id)) {
            windows.last_focused = windows.entries.first().map(|e| e.id);
        }
    }
    let next_lowest = cx.global::<Windows>().entries.first().map(|e| e.id);
    let (store, writer, survivor) = {
        let windows = cx.global::<Windows>();
        (windows.store.clone(), windows.writer.clone(), windows.entries.first().map(|e| e.frame.clone()))
    };
    for entry in removed {
        // History goes to disk first, then all folder states (incl. in-memory history) to a survivor, so
        // opening the folder elsewhere at once loses no entries or tabs. Only then the extensions stop:
        // their pages know the titles and params of the tabs.
        let flush = entry.frame.update(cx, |frame, cx| frame.history.update(cx, |history, cx| history.flush(cx)));
        cx.spawn(async move |_| flush.await).detach();
        let states = entry.frame.update(cx, Frame::take_all_folder_states);
        drop(entry.frame.update(cx, Frame::shutdown_window));
        if let Some(ref survivor) = survivor {
            survivor.update(cx, |frame, cx| {
                for (folder, state) in states {
                    if frame.open_folder(cx).is_some_and(|cur| recent_folders::same_folder(cur, &folder)) {
                        continue;
                    }
                    frame.adopt_folder_state(folder, state, cx);
                }
            });
        }
        if let Some(ref writer) = writer {
            writer.remove(entry.id, cx);
        }
        store.update(cx, |store, cx| store.close_window(entry.id, cx));
        // `entry` drops here, releasing the closed window's `Entity<Frame>` and subscriptions.
    }
    // Re-evaluate whether any remaining window is visible for dev-extension polling.
    let vis = {
        let windows = cx.global::<Windows>();
        windows
            .entries
            .first()
            .map(|e| (e.frame.read(cx).extensions.clone(), windows.entries.iter().any(|e| e.visible)))
    };
    if let Some((extensions, any)) = vis {
        extensions.update(cx, |extensions, cx| extensions.set_window_visible(any, cx));
    }
    if next_lowest != prev_lowest {
        sync_background_owner(true, cx);
    }
    shell_menus::sync_current(cx);
}

/// Shuts down all open windows, flushes `shell.json`, and stops the store once.
pub fn shutdown(cx: &mut App) -> impl Future<Output = ()> + use<> {
    begin_quit(cx);
    let (frames, store, writer) = if cx.has_global::<Windows>() {
        let windows = cx.global::<Windows>();
        let frames: Vec<Entity<Frame>> = windows.entries.iter().map(|e| e.frame.clone()).collect();
        (frames, Some(windows.store.clone()), windows.writer.clone())
    } else {
        (Vec::new(), None, None)
    };
    let mut flushes = Vec::new();
    for frame in &frames {
        let window_flush = frame.update(cx, Frame::shutdown_window);
        flushes.push(cx.spawn(async move |_| window_flush.await));
    }
    if let Some(writer) = writer {
        let saved = writer.flush(cx);
        flushes.push(cx.spawn(async move |_| saved.await));
    }
    if let Some(store) = store {
        store.update(cx, |store, _| store.shutdown());
    }
    crate::notices::flush(cx);
    async move {
        for task in flushes {
            task.await;
        }
    }
}

/// Shuts down all windows when [`Windows`] is installed, or falls back to `frame.shutdown` in single-window tests.
pub fn shutdown_or(frame: &Entity<Frame>, cx: &mut App) -> impl Future<Output = ()> + use<> {
    let task = if cx.has_global::<Windows>() {
        let fut = shutdown(cx);
        cx.spawn(async move |_| fut.await)
    } else {
        let fut = frame.update(cx, Frame::shutdown);
        cx.spawn(async move |_| fut.await)
    };
    async move {
        task.await;
    }
}

#[cfg(test)]
#[path = "windows_tests.rs"]
mod tests;
