//! The questions Baton itself asks for an extension: whether it may send requests to an address and for a password
//! (`ExtEvent::Ask`), and whether it may open an address in the browser (`ui.openUrl`). They take their turn with the
//! extension's own dialogs in [`ExtHost`].

use std::{cell::Cell, path::PathBuf, rc::Rc};

use baton_bridge::{Answer, Secret};
use baton_ext::origin;
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable as _, Icon, WindowExt as _,
    button::{Button, ButtonVariants as _},
    dialog::{DialogFooter, DialogId},
    input::{Input, InputState},
};
use gpui_kit_assets::IconName;
use serde_json::Value;

use crate::{
    ext_host::{ExtHost, ExtHostEvent},
    theme::{MONO_FONT, text, tokens},
};

/// Closes the dialog on top, which is the one with the button that was pressed, and answers.
fn close_with(host: &Entity<ExtHost>, id: u64, answer: Answer, window: &mut Window, cx: &mut App) {
    window.close_dialog(cx);
    host.update(cx, |host, cx| host.answer_question(id, answer, cx));
}

fn button(name: &'static str, label: &'static str) -> Button {
    Button::new(name).debug_selector(move || name.into()).label(label)
}

/// An address in full, however long it is: what is left out could be what matters.
fn address(id: &'static str, origin: SharedString, cx: &App) -> impl IntoElement {
    let t = tokens(cx);
    div()
        .id(id)
        .debug_selector(move || id.into())
        .w_full()
        .max_h(text(170.))
        .overflow_y_scroll()
        .px(px(10.))
        .py(px(8.))
        .border_1()
        .border_color(t.border)
        .rounded(px(8.))
        .bg(t.surface_2)
        .font_family(MONO_FONT)
        .text_size(text(12.5))
        .text_color(t.text)
        .child(origin)
}

/// What the extension wants, and the address as it is shown.
fn origin_words(name: &str, origin: &str) -> (SharedString, SharedString) {
    if let Some(server) = origin.strip_prefix(origin::TCP) {
        (t!("“{name}” wants to connect directly to this server", name).into(), server.to_owned().into())
    } else if let Some(host) = origin.strip_prefix(origin::DNS) {
        (t!("“{name}” wants to look up this address and connect to its servers", name).into(), host.to_owned().into())
    } else {
        (t!("“{name}” wants to send requests to this address", name).into(), origin.to_owned().into())
    }
}

/// Whether the extension may send requests to `origin`. Whatever closes it without one of the two buttons that allow
/// it denies, Enter too.
pub fn open_origin(
    host: Entity<ExtHost>,
    id: u64,
    name: &str,
    origin: String,
    private: bool,
    window: &mut Window,
    cx: &mut App,
) -> DialogId {
    let (title, origin) = origin_words(name, &origin);
    window.open_alert_dialog(cx, move |dialog, _, cx| {
        let t = tokens(cx);
        let answer = |name, label, answer: fn() -> Answer| {
            let host = host.clone();
            button(name, label).on_click(move |_, window, cx| close_with(&host, id, answer(), window, cx))
        };
        // The focus starts on the first one.
        let footer = DialogFooter::new()
            .child(answer("origin-deny", t!("Deny"), || Answer::Deny))
            .child(answer("origin-once", t!("Just once"), || Answer::Once))
            .child(answer("origin-always", t!("Always allow"), || Answer::Always));
        let warning = private.then(|| {
            div()
                .debug_selector(|| "origin-private".into())
                .flex()
                .items_start()
                .gap(px(6.))
                .text_color(t.warn)
                .child(div().flex_none().h(text(18.)).flex().items_center().child(Icon::new(IconName::TriangleAlert).size(px(14.))))
                .child(div().flex_1().min_w_0().line_height(text(18.)).child(
                    t!("This address is on this computer or your local network (home, office), not the internet. If you don't know what it is, deny it."),
                ))
        });
        let more = t!("“Just once” allows it until the extension stops. You can remove always-allowed addresses on the extension page.");
        let (denied, closed) = (host.clone(), host.clone());
        dialog
            .centered()
            .title(title.clone())
            .child(
                div()
                    .debug_selector(|| "origin-question".into())
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .text_size(text(12.5))
                    .child(address("origin-address", origin.clone(), cx))
                    .children(warning)
                    .child(div().text_color(t.text_2).child(more)),
            )
            .footer(footer)
            .on_ok(move |_, _, cx| {
                denied.update(cx, |host, cx| host.answer_question(id, Answer::Deny, cx));
                true
            })
            .on_close(move |_, _, cx| closed.update(cx, |host, cx| host.answer_question(id, Answer::Deny, cx)))
    })
}

/// From this length on an address may not fit its box, which is then said.
const LONG_URL: usize = 300;

/// Whether `url` may be opened in the browser. Anything but "Open" cancels, Enter too.
pub fn open_url(host: Entity<ExtHost>, id: u64, name: &str, url: String, window: &mut Window, cx: &mut App) -> DialogId {
    let title = SharedString::from(t!("“{name}” wants to open this address in your browser", name));
    // It is ASCII, as the parser writes it.
    let long = (url.len() > LONG_URL)
        .then(|| SharedString::from(tn!(url.len(), "This is a long address ({n} character). Scroll the box and check all of it.", "This is a long address ({n} characters). Scroll the box and check all of it.")));
    let url = SharedString::from(url);
    window.open_alert_dialog(cx, move |dialog, _, cx| {
        let t = tokens(cx);
        let answer = |name, label, open: bool| {
            let host = host.clone();
            button(name, label).on_click(move |_, window, cx| {
                window.close_dialog(cx);
                host.update(cx, |host, cx| host.answer_dialog(id, Ok(Value::Bool(open)), cx));
            })
        };
        // The focus starts on the first one.
        let footer = DialogFooter::new()
            .child(answer("open-url-cancel", t!("Cancel"), false))
            .child(answer("open-url-open", t!("Open"), true));
        let cancel = {
            let host = host.clone();
            move |cx: &mut App| host.update(cx, |host, cx| host.answer_dialog(id, Ok(Value::Bool(false)), cx))
        };
        let cancelled = cancel.clone();
        dialog
            .centered()
            .title(title.clone())
            .child(
                div()
                    .debug_selector(|| "open-url-question".into())
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .text_size(text(12.5))
                    .child(address("open-url-address", url.clone(), cx))
                    .children(long.clone().map(|words| {
                        div().debug_selector(|| "open-url-long".into()).text_color(t.warn).child(words)
                    }))
                    .child(div().text_color(t.text_2).child(t!("An address can carry data with it. If you don't know this one, choose “Cancel”."))),
            )
            .footer(footer)
            .on_ok(move |_, _, cx| {
                cancel(cx);
                true
            })
            .on_close(move |_, _, cx| cancelled(cx))
    })
}

/// What becomes of a password. `readable`: the extension is allowed to read what it saves.
fn secret_note(origin: Option<&str>, readable: bool) -> (String, bool) {
    let words = match (origin, readable) {
        (Some(origin), false) => t!("This value is only sent to {origin}. The extension can't see it.", origin),
        (Some(origin), true) => {
            t!("This value is added to requests to {origin}. This extension may read passwords, so it can also see the value.", origin)
        }
        (None, true) => t!("This extension may read passwords, so it can see and use this value.").to_owned(),
        (None, false) => t!("This value has no set destination. The extension can't see it unless you allow it to read passwords.").to_owned(),
    };
    (words, readable)
}

/// Asks for the password that the extension calls `title`. What is typed is only in the input, which is emptied
/// however the dialog closes, and in the answer.
#[expect(clippy::too_many_arguments)]
pub fn open_secret(
    host: Entity<ExtHost>,
    id: u64,
    name: &str,
    title: String,
    origin: Option<String>,
    readable: bool,
    window: &mut Window,
    cx: &mut App,
) -> DialogId {
    let input = cx.new(|cx| InputState::new(window, cx).masked(true));
    let focused = input.clone();
    window.defer(cx, move |window, cx| focused.update(cx, |input, cx| input.focus(window, cx)));
    // When the extension stops, the dialog is closed from outside.
    let emptied = input.clone();
    let stopped = window.subscribe(&host, cx, move |_, event, window, cx| {
        if matches!(event, ExtHostEvent::CloseDialog { request_id } if *request_id == id) {
            emptied.update(cx, |input, cx| input.set_value("", window, cx));
        }
    });
    let heading = SharedString::from(t!("Enter a password for “{name}”", name));
    let title = SharedString::from(title);
    let (note, warn) = secret_note(origin.as_deref(), readable);
    let note = SharedString::from(note);
    window.open_alert_dialog(cx, move |dialog, _, cx| {
        let _ = &stopped;
        let t = tokens(cx);
        let save = {
            let (host, input) = (host.clone(), input.clone());
            move |window: &mut Window, cx: &mut App| {
                let value = input.read(cx).value().to_string();
                if value.is_empty() || input.read(cx).is_composing() {
                    return false;
                }
                input.update(cx, |input, cx| input.set_value("", window, cx));
                host.update(cx, |host, cx| host.answer_question(id, Answer::Secret(Secret(value)), cx));
                true
            }
        };
        let cancel = {
            let (host, input) = (host.clone(), input.clone());
            move |window: &mut Window, cx: &mut App| {
                input.update(cx, |input, cx| input.set_value("", window, cx));
                host.update(cx, |host, cx| host.answer_question(id, Answer::Deny, cx));
            }
        };
        let (saved, cancelled) = (save.clone(), cancel.clone());
        let footer = DialogFooter::new()
            .child(button("secret-cancel", t!("Cancel")).on_click(move |_, window, cx| {
                window.close_dialog(cx);
                cancelled(window, cx);
            }))
            .child(
                button("secret-save", t!("Save")).primary().disabled(input.read(cx).value().is_empty()).on_click(
                    move |_, window, cx| {
                        if saved(window, cx) {
                            window.close_dialog(cx);
                        }
                    },
                ),
            );
        dialog
            .centered()
            .title(heading.clone())
            .child(
                div()
                    .debug_selector(|| "secret-question".into())
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .text_size(text(12.5))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(div().text_size(text(11.5)).text_color(t.muted).child(t!("The extension's description")))
                            .child(div().text_color(t.text).child(title.clone())),
                    )
                    .child(Input::new(&input).focus_bordered(false).aria_label(t!("Password")))
                    .child(
                        div()
                            .id("secret-note")
                            .max_h(text(170.))
                            .overflow_y_scroll()
                            .text_color(if warn { t.warn } else { t.text_2 })
                            .child(note.clone()),
                    ),
            )
            .footer(footer)
            .on_ok(move |_, window, cx| save(window, cx))
            .on_close(move |_, window, cx| cancel(window, cx))
    })
}

fn start_folder(host: &Entity<ExtHost>, cx: &App) -> PathBuf {
    host.read(cx)
        .folder()
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(std::env::home_dir)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn finish_path(host: &Entity<ExtHost>, id: u64, picked: Option<PathBuf>, cx: &mut AsyncApp) {
    let answer = picked.map_or(Answer::Deny, Answer::Path);
    host.update(cx, |host, cx| host.answer_question(id, answer, cx));
}

fn pick_new_path(host: &Entity<ExtHost>, id: u64, suggested: Option<&str>, cx: &mut App) {
    if !host.read(cx).is_asking(id) {
        return;
    }
    let folder = start_folder(host, cx);
    let picked = cx.prompt_for_new_path(&folder, suggested);
    let host = host.clone();
    cx.spawn(async move |cx| {
        let path = match picked.await {
            Ok(Ok(Some(path))) => Some(path),
            _ => None,
        };
        finish_path(&host, id, path, cx);
    })
    .detach();
}

fn pick_existing_path(host: &Entity<ExtHost>, id: u64, cx: &mut App) {
    if !host.read(cx).is_asking(id) {
        return;
    }
    let picked = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: None,
    });
    let host = host.clone();
    cx.spawn(async move |cx| {
        let path = match picked.await {
            Ok(Ok(Some(paths))) => paths.into_iter().next(),
            _ => None,
        };
        finish_path(&host, id, path, cx);
    })
    .detach();
}

/// Asks whether the extension may save a file, then opens the system save dialog. The question stays active in
/// [`ExtHost`] until the system dialog finishes so no other dialog opens on top.
pub fn open_save_file(
    host: Entity<ExtHost>,
    id: u64,
    name: &str,
    file_name: String,
    window: &mut Window,
    cx: &mut App,
) -> DialogId {
    let title = SharedString::from(t!("“{name}” wants to save a file", name));
    let shown_name = SharedString::from(file_name.clone());
    let picking = Rc::new(Cell::new(false));
    window.open_alert_dialog(cx, move |dialog, _, cx| {
        let t = tokens(cx);
        let cancel = {
            let host = host.clone();
            button("save-file-cancel", t!("Cancel")).on_click(move |_, window, cx| {
                close_with(&host, id, Answer::Deny, window, cx);
            })
        };
        let choose = {
            let (host, picking, file_name) = (host.clone(), picking.clone(), file_name.clone());
            button("save-file-choose", t!("Choose location…")).primary().on_click(move |_, window, cx| {
                if picking.replace(true) {
                    return;
                }
                window.close_dialog(cx);
                pick_new_path(&host, id, Some(&file_name), cx);
            })
        };
        let footer = DialogFooter::new().child(cancel).child(choose);
        let (ok_host, ok_picking, ok_name) = (host.clone(), picking.clone(), file_name.clone());
        let (close_host, close_picking) = (host.clone(), picking.clone());
        dialog
            .centered()
            .title(title.clone())
            .child(
                div()
                    .debug_selector(|| "save-file-question".into())
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .text_size(text(12.5))
                    .child(address("save-file-name", shown_name.clone(), cx))
                    .child(div().text_color(t.text_2).child(t!("Choose where to save it."))),
            )
            .footer(footer)
            .on_ok(move |_, _, cx| {
                if !ok_picking.replace(true) {
                    pick_new_path(&ok_host, id, Some(&ok_name), cx);
                }
                true
            })
            .on_close(move |_, _, cx| {
                if !close_picking.get() {
                    close_host.update(cx, |host, cx| host.answer_question(id, Answer::Deny, cx));
                }
            })
    })
}

#[derive(Clone, Copy)]
pub enum OpenFileKind {
    File { write: bool, create: bool },
    Pem,
}

fn open_file_note(write: bool) -> &'static str {
    if write {
        t!("It will be able to read and change this file.")
    } else {
        t!("It will be able to read this file.")
    }
}

fn open_file_copy(name: &str, kind: OpenFileKind) -> (SharedString, &'static str, bool) {
    match kind {
        OpenFileKind::File { write, create } => {
            (SharedString::from(t!("“{name}” wants to open a file", name)), open_file_note(write), create)
        }
        OpenFileKind::Pem => (
            SharedString::from(t!("“{name}” wants to use a certificate or key file", name)),
            t!("It can use this file to connect to servers, but it can't see what's in it."),
            false,
        ),
    }
}

/// Asks whether the extension may open a file (or use a certificate/key file), then opens the system file picker
/// (or new-file dialog when `create` is true). The question stays active in [`ExtHost`] until the system dialog finishes.
pub fn open_open_file(
    host: Entity<ExtHost>,
    id: u64,
    name: &str,
    kind: OpenFileKind,
    window: &mut Window,
    cx: &mut App,
) -> DialogId {
    let (title, note, create) = open_file_copy(name, kind);
    let picking = Rc::new(Cell::new(false));
    window.open_alert_dialog(cx, move |dialog, _, cx| {
        let t = tokens(cx);
        let cancel = {
            let host = host.clone();
            button("open-file-cancel", t!("Cancel")).on_click(move |_, window, cx| {
                close_with(&host, id, Answer::Deny, window, cx);
            })
        };
        let new_file = create.then(|| {
            let (host, picking) = (host.clone(), picking.clone());
            button("open-file-new", t!("New file…")).on_click(move |_, window, cx| {
                if picking.replace(true) {
                    return;
                }
                window.close_dialog(cx);
                pick_new_path(&host, id, None, cx);
            })
        });
        let choose = {
            let (host, picking) = (host.clone(), picking.clone());
            button("open-file-choose", t!("Choose file…")).primary().on_click(move |_, window, cx| {
                if picking.replace(true) {
                    return;
                }
                window.close_dialog(cx);
                pick_existing_path(&host, id, cx);
            })
        };
        let footer = DialogFooter::new().child(cancel).children(new_file).child(choose);
        let (ok_host, ok_picking) = (host.clone(), picking.clone());
        let (close_host, close_picking) = (host.clone(), picking.clone());
        dialog
            .centered()
            .title(title.clone())
            .child(
                div()
                    .debug_selector(|| "open-file-question".into())
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .text_size(text(12.5))
                    .child(div().debug_selector(|| "open-file-note".into()).text_color(t.text_2).child(note)),
            )
            .footer(footer)
            .on_ok(move |_, _, cx| {
                if !ok_picking.replace(true) {
                    pick_existing_path(&ok_host, id, cx);
                }
                true
            })
            .on_close(move |_, _, cx| {
                if !close_picking.get() {
                    close_host.update(cx, |host, cx| host.answer_question(id, Answer::Deny, cx));
                }
            })
    })
}

#[cfg(test)]
mod tests {
    use std::prelude::v1::test;

    use super::*;

    #[test]
    fn a_server_is_told_from_a_web_address() {
        let words = |origin| origin_words("DB", origin);
        assert_eq!(words("tcp://a.b:5432"), ("“DB” wants to connect directly to this server".into(), "a.b:5432".into()));
        assert_eq!(
            words("dns://cluster0.abcde.mongodb.net"),
            ("“DB” wants to look up this address and connect to its servers".into(), "cluster0.abcde.mongodb.net".into()),
        );
        assert_eq!(words("https://a.b"), ("“DB” wants to send requests to this address".into(), "https://a.b".into()));
    }

    #[test]
    fn what_becomes_of_a_password_goes_by_the_address_and_the_permission() {
        let origin = Some("https://api.github.com");
        assert_eq!(secret_note(origin, false), ("This value is only sent to https://api.github.com. The extension can't see it.".into(), false));
        for origin in [origin, None] {
            let (words, warn) = secret_note(origin, true);
            assert!(warn && !words.contains("can't see"), "{words}");
        }
        assert!(!secret_note(None, false).1);
    }

    #[test]
    fn open_file_note_reflects_write_mode() {
        assert_eq!(open_file_note(false), "It will be able to read this file.");
        assert_eq!(open_file_note(true), "It will be able to read and change this file.");
        let (title, note, create) = open_file_copy("DB", OpenFileKind::Pem);
        assert_eq!(title, "“DB” wants to use a certificate or key file");
        assert_eq!(note, "It can use this file to connect to servers, but it can't see what's in it.");
        assert!(!create);
    }
}
