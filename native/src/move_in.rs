//! The first start as the successor of the Tauri app, which existing users get as an update: brings
//! everything of theirs over. Only in the shipping build (see `edition.rs`), and only once.
//!
//! 1. [`before_backend`]: settings, before the backend reads them (`baton_core::move_in`, `move_in_ui.rs`).
//! 2. [`with_window`]: chats, accounts and teams, through the import the dialog in `import_dialog.rs` uses.
//!
//! What is done is written down after each step, so a crash repeats the step and nothing else does.

use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use baton_bridge::{Dirs, Imported, Preview, Source};
use baton_core::{
    atomic::write_atomic_bytes,
    move_in::{self, Marker, Opened},
};
use gpui::{prelude::*, *};
use gpui_component::{Sizable as _, WindowExt as _, notification::Notification, spinner::Spinner};
use serde_json::{Map, Value};

use crate::{
    edition, import_dialog, import_offer, move_in_ui, recent_folders,
    shell_frame::Frame,
    store::Store,
    theme::{text, tokens},
    toast,
};

const TITLE: &str = mark!("Moving from the previous Baton");
const EXPLANATION: &str = mark!("Importing chats, accounts, and teams. The originals stay as they are.");
const HINT: &str = mark!("You can import again with “Import from the previous Baton” in the menu.");
/// How often to look whether the store has read its files.
const LOAD_STEP: Duration = Duration::from_millis(50);

/// Copies the settings of the Tauri app. Call it before the backend starts.
pub fn before_backend(source: Option<Source>, dirs: &Dirs) {
    if edition::SHIPPING
        && let Err(error) = move_config(source.as_ref(), dirs)
    {
        // The app works without; the next start tries again.
        eprintln!("Couldn't move all settings of the previous Baton: {error}");
    }
}

/// Imports the chats of the Tauri app. Call it when the window opens. The task ends when all of it is over; dropping
/// it would stop the import.
pub fn with_window(frame: &Entity<Frame>, window: &mut Window, cx: &mut App) -> Task<()> {
    if edition::SHIPPING { move_chats(frame, window, cx) } else { Task::ready(()) }
}

// ---- settings ----

fn move_config(source: Option<&Source>, dirs: &Dirs) -> Result<(), String> {
    if Marker::read(&dirs.config).config_done() {
        return Ok(());
    }
    let mut failed = Vec::new();
    let mut opened = Opened::default();
    if let Some(source) = source {
        failed = move_in::copy_config(source, dirs);
        let values = move_in::ui_settings(source);
        opened = move_in_ui::opened(&values);
        for (name, merge) in [("ui.json", move_in_ui::merge_ui as fn(&mut _, &_)), ("prefs.json", move_in_ui::merge_prefs)] {
            if let Err(error) = change_json(&dirs.config.join(name), |object| merge(object, &values)) {
                failed.push(format!("{name}: {error}"));
            }
        }
    }
    if !failed.is_empty() {
        return Err(failed.join(", "));
    }
    Marker::finish_config(&dirs.config, opened).map_err(|error| error.to_string())
}

/// Changes the object in the file. A missing or broken file counts as empty, as it does for its readers.
fn change_json(path: &Path, change: impl FnOnce(&mut Map<String, Value>)) -> io::Result<()> {
    let before: Map<String, Value> = match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Map::new(),
        Err(error) => return Err(error),
    };
    let mut after = before.clone();
    change(&mut after);
    if after == before {
        return Ok(());
    }
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    write_atomic_bytes(path, Value::Object(after).to_string().as_bytes())
}

// ---- chats, accounts and teams ----

fn move_chats(frame: &Entity<Frame>, window: &mut Window, cx: &mut App) -> Task<()> {
    let store = frame.read(cx).store.clone();
    let Some(config) = store.read(cx).config_dir() else { return Task::ready(()) };
    let frame = frame.clone();
    window.spawn(cx, async move |cx| {
        // Fails when the window is gone, and with it the app.
        let _ = run(frame, store, config, cx).await;
    })
}

async fn run(frame: Entity<Frame>, store: Entity<Store>, config: PathBuf, cx: &mut AsyncWindowContext) -> Result<()> {
    let folder = config.clone();
    let marker = cx.background_spawn(async move { Marker::read(&folder) }).await;
    if marker.chats_done() {
        return cx.update(|_, cx| import_offer::start(&frame, cx));
    }
    while !cx.update(|_, cx| store.read(cx).is_loaded())? {
        cx.background_executor().timer(LOAD_STEP).await;
    }
    // Folders that were closed may hold chats too.
    let (search, shown_first, had_imports) = cx.update(|_, cx| {
        let recent = recent_folders::read(cx).unwrap_or_default();
        let store = store.read(cx);
        // Imported by Baton Preview: with nothing new since, the search leaves these folders out.
        let imported = store.state.sessions.iter().filter(|s| s.parent.is_none() && s.extra.contains_key("importedAt"));
        let had_imports: Vec<_> = imported.map(|s| s.cwd.clone()).collect();
        (store.import_preview(&recent), frame.read(cx).active_chat(cx).map(str::to_owned), had_imports)
    })?;
    let found = match search.await {
        Ok(Some(found)) => found,
        Ok(None) => {
            // Unless the backend is just stopping.
            if !cx.update(|_, cx| store.read(cx).can_import)? {
                finish(config, cx).await;
            }
            return Ok(());
        }
        Err(error) => return cx.update(|window, cx| tell(&Err(error), window, cx)),
    };

    // The user may have gone to work meanwhile.
    let moved_on = cx.update(|_, cx| frame.read(cx).active_chat(cx) != shown_first.as_deref())?;
    let opened = if moved_on { Opened::default() } else { marker.opened };
    let result = if has_something(&found) {
        import(&frame, &store, found, &opened, cx).await?
    } else {
        // Chats that went on in both apps are all there is to tell about.
        Ok(Imported { folders: found.folders, ..Imported::default() })
    };
    if let Ok(done) = &result {
        cx.update(|_, cx| {
            import_offer::mark_handled(&had_imports, cx);
            import_offer::mark_imported(done, cx);
        })?;
        finish(config, cx).await;
    }
    cx.update(|window, cx| {
        if result.is_ok() {
            import_offer::start(&frame, cx);
        }
        go_to(&opened, &frame, cx);
        tell(&result, window, cx);
    })
}

fn has_something(found: &Preview) -> bool {
    found.accounts + found.teams > 0 || found.folders.iter().any(|folder| folder.new + folder.updated > 0)
}

/// Imports everything that was found, behind a dialog that stays until it is over.
async fn import(
    frame: &Entity<Frame>,
    store: &Entity<Store>,
    found: Preview,
    opened: &Opened,
    cx: &mut AsyncWindowContext,
) -> Result<Result<Imported, String>> {
    let (dialog, work) = cx.update(|window, cx| {
        let folders = found.folders.into_iter().map(|folder| folder.path).collect();
        let shown = crate::windows::all_open_keys(frame, cx);
        let work = store.update(cx, |store, cx| {
            let work = store.import_chats(folders, shown, cx);
            store.activate_after_import(opened.active.clone());
            work
        });
        let dialog = window.open_dialog(cx, |dialog, _, cx| {
            dialog
                .w(px(400.))
                .title(baton_i18n::text(TITLE))
                .close_button(false)
                .overlay_closable(false)
                .keyboard(false)
                .on_ok(|_, _, _| false)
                .on_cancel(|_, _, _| false)
                .child(
                    div()
                        .debug_selector(|| "move-in".into())
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .text_size(text(13.))
                        .text_color(tokens(cx).muted)
                        .child(Spinner::new().small())
                        .child(div().flex_1().min_w_0().line_height(relative(1.5)).child(baton_i18n::text(EXPLANATION))),
                )
        });
        (dialog, work)
    })?;
    let result = work.await;
    cx.update(|window, cx| window.close_dialog_by_id(dialog, cx))?;
    Ok(result)
}

async fn finish(config: PathBuf, cx: &mut AsyncWindowContext) {
    let written = cx.background_spawn(async move { Marker::finish_chats(&config) }).await;
    if let Err(error) = written {
        eprintln!("Couldn't record what was moved from the previous Baton: {error}");
    }
}

/// Shows the conversation that was open in the other app, or else its folder.
fn go_to(opened: &Opened, frame: &Entity<Frame>, cx: &mut App) {
    let window = frame.read(cx).window;
    let store = frame.read(cx).store.read(cx);
    if store.is_composing(window) {
        return;
    }
    let key = opened.active.as_deref().map(|key| store.current_key(key).to_owned());
    let key = key.filter(|key| store.state.session(key).is_some());
    let folder = opened.folder.as_ref().and_then(|folder| {
        let state = &store.state;
        state.workspaces.iter().find(|known| recent_folders::same_folder(known, folder) && !state.missing.contains(*known))
    });
    match (key, folder.cloned()) {
        (Some(key), _) => frame.update(cx, |frame, cx| frame.open(&key, cx)),
        (None, Some(folder)) => frame.update(cx, |frame, cx| frame.select_folder(folder, cx)),
        (None, None) => {}
    }
}

/// The title and the lines below it; `None` when there is nothing to say.
fn summary(done: &Imported) -> Option<(String, Vec<String>)> {
    let left_out = done.folders.iter().any(|folder| folder.diverged > 0) || !done.failed.is_empty();
    let (title, mut more) = import_dialog::outcome(done);
    if !done.failed.is_empty() {
        more.push(tn!(done.failed.len(), "Couldn't import {n} item.", "Couldn't import {n} items."));
    }
    if left_out {
        more.push(baton_i18n::text(HINT).into());
    }
    let got = done.accounts + done.teams > 0 || done.folders.iter().any(|folder| folder.new + folder.updated > 0);
    (got || left_out).then_some((title, more))
}

fn tell(result: &Result<Imported, String>, window: &mut Window, cx: &mut App) {
    let note = match result {
        Ok(done) => {
            for line in &done.failed {
                eprintln!("Couldn't import from the previous Baton: {line}");
            }
            let Some((title, more)) = summary(done) else { return };
            let complete = !more.iter().any(|line| line == baton_i18n::text(HINT));
            let note = if complete { Notification::success(more.join(" ")) } else { Notification::warning(more.join(" ")) };
            // Stays until it was read if something is missing.
            note.title(title).autohide(complete)
        }
        Err(error) => Notification::error(format!("{error} {}", baton_i18n::text(HINT))).title(t!("Couldn't move from the previous Baton.")).autohide(false),
    };
    toast::push(window, note, cx);
}

#[cfg(test)]
#[path = "move_in_tests.rs"]
mod tests;
