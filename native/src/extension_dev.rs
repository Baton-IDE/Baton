//! Making extensions: the dialog that writes a new one from the example, and loading one from its
//! folder. Installing, live reload and errors are [`ExtensionsStore`]'s.

use std::path::Path;

use baton_core::extensions::InstalledExtension;
use baton_ext::{manifest::Contributions, permissions::Permissions};
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    dialog::DialogId,
    input::{Input, InputEvent, InputState},
};
use serde_json::Value;

use crate::{
    ext_host::valid_ext_id,
    ext_permissions::Question,
    notices::Target,
    prefs::Prefs,
    recent_folders::same_folder,
    shell_frame::Frame,
    shell_menu::tip,
    theme::{MONO_FONT, text, tokens},
    themes,
    toast::{self, Toast},
};

pub const CREATE: &str = mark!("New extension…");
pub const LOAD: &str = mark!("Load from folder…");
/// The key in [`Prefs`] that says the user was told what loading a folder means.
pub const TOLD: &str = "devExtensionNotice";
const RUNS_CODE: &str = mark!("The extension's code will run. Load only folders you made or trust.");
const DEFAULT_ID: &str = "my-extension";
const MAX_ID: usize = 64;
/// The script of the example, which is opened to go on with.
pub const MAIN: &str = "main.js";
/// A manifest is far smaller; a larger file isn't read just for its id.
const MAX_MANIFEST: u64 = 1024 * 1024;

/// What a name gives as an id: its ASCII letters and digits, joined by `-`.
fn id_from_name(name: &str) -> String {
    let mut id = String::new();
    for letter in name.chars().map(|letter| letter.to_ascii_lowercase()) {
        if letter.is_ascii_alphanumeric() {
            id.push(letter);
        } else if !id.is_empty() && !id.ends_with('-') {
            id.push('-');
        }
    }
    id.truncate(MAX_ID);
    let id = id.trim_end_matches('-');
    // A Korean name followed by "2" should not become "2".
    if id.contains(|letter: char| letter.is_ascii_lowercase()) { id.to_owned() } else { DEFAULT_ID.to_owned() }
}

/// What is wrong with an id; `taken` tells whether an installed extension has it.
fn id_problem(id: &str, taken: bool) -> Option<&'static str> {
    if id.is_empty() {
        Some(t!("Enter an ID."))
    } else if id.len() > MAX_ID {
        Some(t!("An ID can be up to 64 characters."))
    } else if !valid_ext_id(id) {
        Some(t!("Use only lowercase letters, numbers, and -."))
    } else if taken {
        Some(t!("An installed extension already has this ID. Use another one."))
    } else {
        None
    }
}

fn home() -> Option<String> {
    std::env::home_dir()?.into_os_string().into_string().ok().filter(|home| !home.is_empty())
}

/// A path as it is shown: `~` for the home folder.
pub fn short_path(path: &str) -> String {
    shorten(path, home().as_deref())
}

fn shorten(path: &str, home: Option<&str>) -> String {
    let rest = home.and_then(|home| path.strip_prefix(home.trim_end_matches(['/', '\\'])));
    match rest {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => format!("~{rest}"),
        _ => path.to_owned(),
    }
}

/// Where a new extension goes unless the user says otherwise: beside the open folder.
fn default_parent(open: Option<&str>) -> String {
    let beside = open.and_then(|folder| Path::new(folder).parent()).and_then(Path::to_str);
    beside.filter(|parent| !parent.is_empty()).map(str::to_owned).or_else(home).unwrap_or_else(|| "/".to_owned())
}

/// Opens the dialog for a new extension, unless a dialog is open already. Only the command palette offers it:
/// most people only install extensions.
pub fn open_create(frame: &Entity<Frame>, window: &mut Window, cx: &mut App) {
    let frame = frame.clone();
    // The menu it is chosen from is closed first, which gives the focus back.
    window.defer(cx, move |window, cx| {
        if window.has_active_dialog(cx) {
            return;
        }
        let view = cx.new(|cx| CreateDialog::new(frame, window, cx));
        let shown = view.clone();
        let dialog = window.open_dialog(cx, move |dialog, _, _| {
            let confirmed = shown.clone();
            dialog.w(px(460.)).title(t!("New extension")).child(shown.clone()).on_ok(move |_, window, cx| {
                confirmed.update(cx, |view, cx| view.on_enter(window, cx));
                false
            })
        });
        view.update(cx, |view, _| view.dialog = Some(dialog));
    });
}

struct CreateDialog {
    frame: Entity<Frame>,
    name: Entity<InputState>,
    id: Entity<InputState>,
    /// The id made from the name. As long as the field has it, it follows the name.
    made_id: String,
    parent: String,
    /// Whether a name is missed, once "Create" was pressed without one.
    tried: bool,
    error: Option<String>,
    working: bool,
    dialog: Option<DialogId>,
    _changes: [Subscription; 2],
}

impl CreateDialog {
    fn new(frame: Entity<Frame>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let made_id = id_from_name("");
        let name = cx.new(|cx| InputState::new(window, cx).placeholder(t!("My extension")));
        let id = cx.new(|cx| InputState::new(window, cx).placeholder(DEFAULT_ID).default_value(made_id.clone()));
        let changes = [
            cx.subscribe_in(&name, window, |this, name, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    let made = id_from_name(&name.read(cx).value());
                    if this.id.read(cx).value() == this.made_id {
                        this.id.update(cx, |id, cx| id.set_value(made.clone(), window, cx));
                        this.made_id = made;
                    }
                    this.error = None;
                    cx.notify();
                }
            }),
            cx.subscribe_in(&id, window, |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.error = None;
                    cx.notify();
                }
            }),
        ];
        let focused = name.clone();
        window.defer(cx, move |window, cx| focused.update(cx, |name, cx| name.focus(window, cx)));
        let parent = default_parent(frame.read(cx).open_folder(cx));
        Self { frame, name, id, made_id, parent, tried: false, error: None, working: false, dialog: None, _changes: changes }
    }

    fn on_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.name.read(cx).is_composing() && !self.id.read(cx).is_composing() {
            self.submit(window, cx);
        }
    }

    fn id_problem(&self, cx: &App) -> Option<&'static str> {
        let id = self.id.read(cx).value();
        id_problem(&id, themes::installed(cx).iter().any(|one| one.manifest.id == *id))
    }

    fn name_problem(&self, cx: &App) -> Option<&'static str> {
        (self.tried && self.name.read(cx).value().trim().is_empty()).then_some(t!("Enter a name."))
    }

    fn choose_parent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = pick(t!("Create in this folder"), cx);
        cx.spawn_in(window, async move |this, cx| {
            let picked = picked.await;
            let _ = this.update(cx, |this, cx| {
                match picked {
                    Ok(Some(folder)) => (this.parent, this.error) = (folder, None),
                    Ok(None) => {}
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        self.tried = true;
        cx.notify();
        let wrong = match (self.name_problem(cx), self.id_problem(cx)) {
            (Some(_), _) => Some(&self.name),
            (None, Some(_)) => Some(&self.id),
            (None, None) => None,
        };
        if let Some(field) = wrong.cloned() {
            return field.update(cx, |field, cx| field.focus(window, cx));
        }
        (self.working, self.error) = (true, None);
        let (name, id) = (self.name.read(cx).value().trim().to_owned(), self.id.read(cx).value().to_string());
        let frame = self.frame.clone();
        let store = frame.read(cx).extensions.clone();
        let create = store.update(cx, |store, cx| store.create(self.parent.clone(), id.clone(), name, cx));
        cx.spawn_in(window, async move |this, cx| {
            let folder = match create.await {
                Ok(folder) => folder,
                Err(error) => {
                    let _ = this.update(cx, |this, cx| {
                        (this.working, this.error) = (false, Some(error));
                        cx.notify();
                    });
                    return;
                }
            };
            // From here on it goes to the end, also if the dialog was closed meanwhile.
            let Ok(load) = cx.update(|_, cx| store.update(cx, |store, cx| store.load_dev(folder.clone(), None, cx))) else { return };
            let loaded = load.await;
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |this, cx| this.close(window, cx));
                let page = loaded.as_ref().ok().cloned();
                frame.update(cx, |frame, cx| frame.open_new_extension(folder, page.as_deref(), cx));
                let note = match loaded {
                    Ok(id) => Toast::success(t!("Extension created. Changes apply when you save.")).target(Target::Extension(id)),
                    Err(error) => Toast::error(t!("Created the extension but couldn't load it: {error}", error)),
                };
                toast::push(window, note, cx);
            });
        })
        .detach();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = self.dialog.take() {
            window.close_dialog_by_id(dialog, cx);
        }
    }
}

impl Render for CreateDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens(cx);
        let error = |selector: &'static str, words: SharedString| {
            div().debug_selector(move || selector.into()).text_size(text(11.5)).text_color(t.danger).child(words)
        };
        let field = |label: &'static str, body: AnyElement| {
            let label = div().text_size(text(12.5)).font_weight(FontWeight::MEDIUM).child(label);
            div().flex().flex_col().gap(px(4.)).child(label).child(body)
        };
        let full = self.parent.clone();
        let parent = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .id("create-parent-path")
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(MONO_FONT)
                    .text_size(text(12.))
                    .text_color(t.text_2)
                    .tooltip(tip(full.clone()))
                    .child(short_path(&full)),
            )
            .child(
                Button::new("create-parent")
                    .debug_selector(|| "create-parent".into())
                    .small()
                    .label(t!("Choose folder"))
                    .disabled(self.working)
                    .on_click(cx.listener(|this, _, window, cx| this.choose_parent(window, cx))),
            );
        let id = Input::new(&self.id).small().font_family(MONO_FONT).aria_label(t!("ID")).disabled(self.working);
        let name = Input::new(&self.name).small().aria_label(t!("Name")).disabled(self.working);
        div()
            .debug_selector(|| "create-extension".into())
            .flex()
            .flex_col()
            .gap(px(12.))
            .text_color(t.text)
            .child(
                field(t!("Name"), name.into_any_element())
                    .children(self.name_problem(cx).map(|words| error("create-error-name", words.into()))),
            )
            .child(
                field(t!("ID"), id.into_any_element()).child(match self.id_problem(cx) {
                    Some(words) => error("create-error-id", words.into()),
                    None => div().text_size(text(11.5)).text_color(t.muted).child(t!("A new folder with this name will be created.")),
                }),
            )
            .child(field(t!("Location"), parent.into_any_element()))
            .children(self.error.clone().map(|words| error("create-error", words.into())))
            .child(
                div()
                    .mt(px(4.))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("create-cancel")
                            .debug_selector(|| "create-cancel".into())
                            .small()
                            .label(t!("Cancel"))
                            .disabled(self.working)
                            .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
                    )
                    .child(
                        Button::new("create-submit")
                            .debug_selector(|| "create-submit".into())
                            .primary()
                            .small()
                            .label(if self.working { t!("Creating…") } else { t!("Create") })
                            .loading(self.working)
                            .disabled(self.working)
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
    }
}

/// Asks for one folder; `None` if the user chose none.
fn pick(prompt: &'static str, cx: &App) -> impl Future<Output = Result<Option<String>, String>> + use<> {
    let picked = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some(prompt.into()),
    });
    async move {
        let path = match picked.await {
            Ok(Ok(paths)) => paths.and_then(|paths| paths.into_iter().next()),
            Ok(Err(error)) => return Err(t!("Couldn't open the folder picker: {error}", error)),
            Err(_) => None,
        };
        let unreadable = |_| t!("Couldn't use the folder: its name has unreadable characters.").to_owned();
        path.map(|path| path.into_os_string().into_string().map_err(unreadable)).transpose()
    }
}

/// What has to be known of the extension in a folder before it is loaded.
struct Found {
    id: String,
    /// Empty also if they can't be read: then its page says what is wrong.
    permissions: Permissions,
}

/// Reads the manifest of a folder. What is wrong with one that has no id is said when it is loaded.
fn read_manifest(folder: &str) -> Option<Found> {
    let path = Path::new(folder).join("extension.json");
    if std::fs::metadata(&path).ok()?.len() > MAX_MANIFEST {
        return None;
    }
    let manifest: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let id = manifest["id"].as_str()?.to_owned();
    let contributes = manifest["contributes"].as_object().map(Contributions::read);
    let permissions = contributes.and_then(|read| read.ok().flatten()).map(|all| all.code.permissions).unwrap_or_default();
    Some(Found { id, permissions })
}

/// Asks for the folder of an extension and loads it.
pub fn pick_and_load(frame: &Entity<Frame>, window: &mut Window, cx: &mut App) {
    let frame = frame.clone();
    let picked = pick(t!("Load extension"), cx);
    window
        .spawn(cx, async move |cx| {
            let folder = match picked.await {
                Ok(Some(folder)) => folder,
                Ok(None) => return,
                Err(error) => {
                    let _ = cx.update(|window, cx| toast::push(window, Toast::error(error), cx));
                    return;
                }
            };
            let read = folder.clone();
            let found = cx.background_spawn(async move { read_manifest(&read) }).await;
            let _ = cx.update(|window, cx| ask_and_load(&frame, folder, found, window, cx));
        })
        .detach();
}

/// Before the first folder it is said that its code runs; and it is always asked if an extension is replaced or if
/// something it requests isn't allowed yet.
fn ask_and_load(frame: &Entity<Frame>, folder: String, found: Option<Found>, window: &mut Window, cx: &mut App) {
    let installed = found.as_ref().and_then(|found| themes::installed(cx).iter().find(|one| one.manifest.id == found.id));
    let same = |one: &&InstalledExtension| one.dev_folder().is_some_and(|from| same_folder(from, &folder));
    let replaced = installed
        .filter(|one| !same(one))
        .map(|one| t!("The installed “{name}” extension will be replaced with the one in this folder.", name = one.manifest.name));
    let granted = installed.filter(same).map(|one| Permissions::read_granted(&one.granted)).unwrap_or_default();
    let wanted = found.as_ref().map(|found| found.permissions.missing_from(&granted)).unwrap_or_default();
    let grant = found.map(|found| (found.id, granted.with(&wanted)));
    let first = Prefs::get(TOLD, cx) != Value::Bool(true);
    let lines: Vec<String> = first.then(|| baton_i18n::text(RUNS_CODE).to_owned()).into_iter().chain(replaced).collect();
    if lines.is_empty() && wanted.is_empty() {
        return load(frame, folder, grant, window, cx);
    }
    let question = Question { title: t!("Load the extension in this folder?").to_owned(), lines, wanted, has: granted, ok: t!("Load") };
    let frame = frame.clone();
    question.ask(
        move |window, cx| {
            Prefs::set(TOLD, Value::Bool(true), cx);
            load(&frame, folder.clone(), grant.clone(), window, cx);
        },
        window,
        cx,
    );
}

fn load(frame: &Entity<Frame>, folder: String, grant: Option<(String, Permissions)>, window: &mut Window, cx: &mut App) {
    let (store, frame) = (frame.read(cx).extensions.clone(), frame.clone());
    let load = store.update(cx, |store, cx| store.load_dev(folder, grant, cx));
    window
        .spawn(cx, async move |cx| {
            let loaded = load.await;
            let _ = cx.update(|window, cx| match loaded {
                Ok(id) => {
                    if !frame.update(cx, |frame, cx| frame.open_extension_page(&id, cx)) {
                        toast::push(
                            window,
                            Toast::success(t!("Extension loaded. Changes apply when you save.")).target(Target::Extension(id)),
                            cx,
                        );
                    }
                }
                Err(error) => toast::push(window, Toast::error(t!("Couldn't load the extension: {error}", error)), cx),
            });
        })
        .detach();
}

#[cfg(test)]
#[path = "extension_dev_tests.rs"]
mod tests;
