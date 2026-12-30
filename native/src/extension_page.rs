//! The page of one extension, in a tab beside the conversations (`DocKind::Extension`). It shows and
//! does the same as the extensions view, through [`ExtensionsStore`].

use baton_core::lang_servers::{ServerSource, ServerStatus};
use baton_ext::{
    manifest::{Contributions, Place},
    protocol::Level,
};
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable as _, Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    switch::Switch,
};
use serde_json::Value;

use crate::{
    ext_host::{ExtState, LogEntry},
    ext_permissions,
    ext_view::icon_by_name,
    extension_dev::short_path,
    extension_settings::ExtSettings,
    extensions_panel::{NOT_ALLOWED, UNLIST, dev_pill, install_button, problem, progress, tile},
    extensions_store::{Extension, ExtensionsStore, FILE_ICONS, THEMES, server_specs, size_text, source_text},
    file_icons::{self, FileIconManifest, FileIcons},
    recent_folders::same_folder,
    settings::{self, SettingsTab},
    shell_frame::Frame,
    shell_menu::tip,
    theme::{MONO_FONT, text, tokens},
    themes::{self, ThemeData},
};

/// Only web addresses are opened, as in the React app.
fn web_address(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

fn state_text(server: &ServerStatus) -> String {
    match &server.source {
        ServerSource::Installed { version, outdated: false } => t!("Installed by Baton · {version}", version),
        ServerSource::Installed { version, outdated: true } => t!("Update available · now {version}", version),
        ServerSource::System { path } => t!("Using the copy on this computer · {path}", path = path.display()),
        ServerSource::Missing => t!("Not installed").to_owned(),
    }
}

/// The endings and names of the files that its language servers are for.
fn supported_files(one: &Extension, cx: &App) -> Vec<String> {
    let installed = themes::installed(cx).iter().find(|installed| installed.manifest.id == one.id);
    let mut files: Vec<String> = match installed {
        Some(installed) => server_specs(installed)
            .into_iter()
            .flat_map(|spec| spec.languages)
            .flat_map(|language| language.extensions.into_iter().chain(language.filenames))
            .collect(),
        None => one.keywords.iter().filter(|keyword| keyword.starts_with('.')).cloned().collect(),
    };
    let mut seen = std::collections::HashSet::new();
    files.retain(|file| seen.insert(file.clone()));
    files
}

pub struct ExtensionPage {
    frame: Entity<Frame>,
    store: Entity<ExtensionsStore>,
    id: String,
    focus: FocusHandle,
    scroll: ScrollHandle,
    log_scroll: ScrollHandle,
    /// The last log entry that was drawn.
    last_log: Option<u64>,
    asked: bool,
    /// Only while the extension is enabled and has settings.
    settings: Option<Entity<ExtSettings>>,
    _subscriptions: [Subscription; 3],
}

impl ExtensionPage {
    pub fn new(frame: Entity<Frame>, id: String, cx: &mut Context<Self>) -> Self {
        let store = frame.read(cx).extensions.clone();
        let ext_host = frame.read(cx).ext_host.clone();
        let subscriptions = [
            cx.observe(&store, |_, _, cx| cx.notify()),
            cx.observe(&ext_host, |_, _, cx| cx.notify()),
            cx.observe_global::<FileIcons>(|_, cx| cx.notify()),
        ];
        Self {
            frame,
            store,
            id,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            log_scroll: ScrollHandle::new(),
            last_log: None,
            asked: false,
            settings: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn set_id(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.id != id {
            self.id = id.to_owned();
            self.scroll.set_offset(Point::default());
            self.last_log = None;
            cx.notify();
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
    }

    /// Install, update, turn on or off, remove.
    fn actions(&self, one: &Extension, cx: &App) -> Div {
        let state = self.store.read(cx);
        let row = div().flex().flex_wrap().items_center().gap(px(6.)).min_h(px(24.));
        if let Some(busy) = state.busy(&one.id) {
            return row.child(progress(busy, cx));
        }
        let button = |action: &str, label: &'static str| {
            let name = format!("page-{action}-{}", one.id);
            let selector = name.clone();
            Button::new(SharedString::from(name)).debug_selector(move || selector.clone()).xsmall().label(label)
        };
        let (toggle, remove) = (self.store.clone(), self.store.clone());
        let (toggled, removed) = (one.id.clone(), one.id.clone());
        row.children((!one.installed() || one.update.is_some()).then(|| install_button(&self.store, "page-", one, cx)))
            .when_some(one.enabled, |row, enabled| {
                row.child(
                    button("toggle", if enabled { t!("Disable") } else { t!("Enable") })
                        .on_click(move |_, _, cx| toggle.update(cx, |store, cx| store.toggle(&toggled, cx))),
                )
                .when(one.is_dev(), |row| {
                    let (store, id) = (self.store.clone(), one.id.clone());
                    let reload = button("reload", t!("Reload"));
                    row.child(reload.on_click(move |_, _, cx| store.update(cx, |store, cx| store.reload_dev(&id, cx))))
                })
                .child(button("delete", if one.is_dev() { baton_i18n::text(UNLIST) } else { t!("Uninstall") }).on_click(move |_, _, cx| remove.update(cx, |store, cx| store.uninstall(&removed, cx))))
            })
    }

    /// Where an extension that is being made comes from, and why its last save isn't in use.
    fn dev_folder(&self, one: &Extension, cx: &App) -> Option<Div> {
        let folder = one.dev_folder.clone()?;
        let t = tokens(cx);
        let is_open = self.frame.read(cx).open_folder(cx).is_some_and(|open| same_folder(open, &folder));
        let (frame, target) = (self.frame.clone(), folder.clone());
        let open = Button::new("page-open-folder")
            .debug_selector(|| "page-open-folder".into())
            .xsmall()
            .label(t!("Open folder"))
            .disabled(is_open)
            .on_click(move |_, _, cx| frame.update(cx, |frame, cx| frame.open_recent_folder(target.clone(), cx)));
        let error = self.store.read(cx).dev_error(&one.id).map(|error| {
            div()
                .debug_selector(|| "page-dev-error".into())
                .flex()
                .flex_col()
                .gap(px(2.))
                .text_size(text(12.))
                .child(div().text_color(t.danger).child(t!("Couldn't load the folder's contents: {error}", error)))
                .child(div().text_color(t.muted).child(t!("The last loaded version is used until you fix it and save.")))
        });
        let path = div()
            .id("page-dev-path")
            .debug_selector(|| "page-dev-path".into())
            .flex_1()
            .min_w_0()
            .truncate()
            .font_family(MONO_FONT)
            .text_size(text(12.))
            .child(short_path(&folder))
            .tooltip(tip(folder));
        let card = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(10.))
            .border_1()
            .border_color(t.border)
            .rounded(px(8.))
            .child(div().flex().items_center().gap(px(8.)).child(path).child(open))
            .children(error)
            .child(
                div()
                    .text_size(text(12.))
                    .text_color(t.muted)
                    .child(match one.enabled {
                        Some(true) => t!("Changes apply when you save. Removing it from the list doesn't delete this folder."),
                        _ => t!("Saved changes don't apply while it's disabled. Removing it from the list doesn't delete this folder."),
                    }),
            );
        Some(section(t!("Development folder"), cx).child(card))
    }

    /// That something it requests isn't allowed, with the button for all of it.
    fn not_allowed(&self, one: &Extension, cx: &App) -> Option<Div> {
        let state = self.store.read(cx);
        let missing = state.not_allowed(&one.id, cx);
        if missing.is_empty() {
            return None;
        }
        let t = tokens(cx);
        let (store, id) = (self.store.clone(), one.id.clone());
        let allow = Button::new("page-allow-all")
            .debug_selector(|| "page-allow-all".into())
            .xsmall()
            .label(t!("Allow all"))
            .disabled(state.busy(&one.id).is_some())
            .on_click(move |_, _, cx| store.update(cx, |store, cx| store.allow(&id, &missing, true, cx)));
        let words = div().flex_1().min_w_0().text_color(t.warn).child(t!("{reason}. Those features don't work.", reason = baton_i18n::text(NOT_ALLOWED)));
        let notice = div()
            .debug_selector(|| "page-not-allowed".into())
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .py(px(8.))
            .border_1()
            .border_color(t.border)
            .rounded(px(8.))
            .text_size(text(12.5));
        Some(notice.child(words).child(div().flex_none().child(allow)))
    }

    /// What an extension with code requests: switches once it is installed, only to be read before.
    fn permissions(&self, one: &Extension, cx: &App) -> Option<Div> {
        let t = tokens(cx);
        let state = self.store.read(cx);
        let section = section(t!("Permissions"), cx).debug_selector(|| "page-permissions".into());
        let requested = match state.requested(&one.id, cx) {
            Ok(requested) => requested,
            // With the rest of the manifest it is said below.
            Err(_) if one.installed() => return None,
            Err(error) => {
                let words = t!("Couldn't read the requested permissions: {error}", error);
                return Some(section.child(div().text_size(text(12.5)).text_color(t.danger).child(words)));
            }
        };
        if requested.is_empty() {
            return None;
        }
        let card = div().flex().flex_col().gap(px(10.)).p(px(10.)).border_1().border_color(t.border).rounded(px(8.));
        let card = if one.installed() {
            let granted = state.granted(&one.id, cx);
            let busy = state.busy(&one.id).is_some();
            card.children(ext_permissions::rows(&requested).iter().map(|row| {
                let on = row.part.missing_from(&granted).is_empty();
                let partly = !on && !row.part.allowed_by(&granted).is_empty();
                let name = format!("page-allow-{}", row.id);
                let (selector, store, id, part) = (name.clone(), self.store.clone(), one.id.clone(), row.part.clone());
                let switch = Switch::new(SharedString::from(name))
                    .checked(on)
                    .disabled(busy)
                    .accessibility_label(row.words.clone())
                    .on_click(move |on: &bool, _, cx| store.update(cx, |store, cx| store.allow(&id, &part, *on, cx)));
                let switch = div().debug_selector(move || selector.clone()).child(switch).into_any_element();
                let some = if row.id == "http" { t!("Only some addresses are allowed.") } else { t!("Only some paths are allowed.") };
                ext_permissions::row_view("page-", row, partly.then_some(some), Some(switch), cx)
            }))
        } else {
            card.child(ext_permissions::list("page-", &requested, cx))
        };
        let everywhere = ext_permissions::everywhere(&requested).map(|words| div().text_size(text(12.)).text_color(t.muted).child(words));
        Some(section.child(card.children(ext_permissions::warning("page-", &requested, cx))).children(everywhere))
    }

    /// The addresses the user always allows it to send requests to, to take that back.
    fn origins(&self, one: &Extension, cx: &App) -> Option<Div> {
        let state = self.store.read(cx);
        let origins = state.origins(&one.id, cx);
        if origins.is_empty() {
            return None;
        }
        let t = tokens(cx);
        let busy = state.busy(&one.id).is_some();
        let rows = origins.into_iter().map(|(origin, private)| {
            let (shown, note) = origin_label(&origin);
            let shown = shown.to_owned();
            let name = format!("page-forget-{origin}");
            let (selector, store, id, forgotten) = (name.clone(), self.store.clone(), one.id.clone(), origin.clone());
            let forget = Button::new(SharedString::from(name))
                .debug_selector(move || selector.clone())
                .xsmall()
                .label(t!("Remove"))
                .accessibility_label(t!("Remove {origin}", origin = shown))
                .disabled(busy)
                .on_click(move |_, _, cx| store.update(cx, |store, cx| store.forget_origin(&id, &forgotten, cx)));
            let selector = format!("page-origin-{origin}");
            div()
                .debug_selector(move || selector.clone())
                .flex()
                .items_start()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .text_size(text(12.))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_baseline()
                                .gap_x(px(6.))
                                .child(div().font_family(MONO_FONT).child(shown))
                                .children(note.map(|note| div().text_color(t.muted).child(note))),
                        )
                        .when(private, |origin| origin.child(div().text_color(t.warn).child(t!("Allowed even on this computer or your local network.")))),
                )
                .child(div().flex_none().child(forget))
        });
        let card = div().flex().flex_col().gap(px(10.)).p(px(10.)).border_1().border_color(t.border).rounded(px(8.));
        let note = t!("If you remove one, you're asked again at the next request. A running extension restarts.");
        Some(
            section(t!("Always allowed addresses"), cx)
                .debug_selector(|| "page-origins".into())
                .child(card.children(rows))
                .child(div().text_size(text(12.)).text_color(t.muted).child(note)),
        )
    }

    fn server(&self, server: &ServerStatus, cx: &App) -> Div {
        let t = tokens(cx);
        let id = &server.spec.id;
        let busy = self.store.read(cx).busy(&self.id).is_some();
        let button = |action: &str, label: &'static str| {
            let name = format!("server-{action}-{id}");
            let selector = name.clone();
            Button::new(SharedString::from(name)).debug_selector(move || selector.clone()).xsmall().label(label).disabled(busy)
        };
        let download = |button: Button| {
            let (store, extension, server) = (self.store.clone(), self.id.clone(), id.clone());
            button.on_click(move |_, window, cx| {
                store.update(cx, |store, cx| store.download(&extension, vec![server.clone()], window, cx))
            })
        };
        let can = server.can_install && server.blocked.is_none();
        let buttons = match &server.source {
            ServerSource::Missing => vec![can.then(|| download(button("install", t!("Install")).primary()))],
            ServerSource::Installed { outdated, .. } => {
                let (store, extension, server_id) = (self.store.clone(), self.id.clone(), id.clone());
                vec![
                    (*outdated && can).then(|| download(button("update", t!("Update")).primary())),
                    Some(button("remove", t!("Delete")).on_click(move |_, _, cx| {
                        store.update(cx, |store, cx| store.remove_servers(&extension, vec![server_id.clone()], cx))
                    })),
                ]
            }
            ServerSource::System { .. } => Vec::new(),
        };
        let size = server.size.map(size_text);
        let selector = format!("server-{id}");
        let muted = |words: String| div().text_size(text(12.)).text_color(t.muted).child(words);
        div()
            .debug_selector(move || selector.clone())
            .flex()
            .flex_col()
            .gap(px(4.))
            .p(px(10.))
            .border_1()
            .border_color(t.border)
            .rounded(px(8.))
            .child(div().font_weight(FontWeight::MEDIUM).child(server.spec.name.clone()))
            .child(div().text_size(text(12.5)).child(state_text(server)))
            .child(muted(source_text(&server.spec)))
            .children(size.map(muted))
            .child(div().flex().flex_wrap().gap(px(6.)).children(buttons.into_iter().flatten()))
    }

    fn servers(&self, one: &Extension, cx: &App) -> Option<Div> {
        if !one.servers {
            return None;
        }
        let section = section(t!("Language server"), cx);
        if !one.installed() {
            return Some(section.child(note(t!("Install to see the status of the language server."), cx)));
        }
        let rows: Vec<_> = self.store.read(cx).servers_of(&one.id).map(|server| self.server(server, cx)).collect();
        if rows.is_empty() {
            return Some(section.child(note(t!("Couldn't read the language server's information."), cx)));
        }
        Some(section.children(rows))
    }

    /// The themes of an installed extension with their colours.
    fn themes(&self, one: &Extension, cx: &App) -> Option<Div> {
        let installed = themes::installed(cx).iter().find(|installed| installed.manifest.id == one.id)?;
        let raw = installed.manifest.contributes.get(THEMES).and_then(Value::as_array)?;
        let t = tokens(cx);
        let rows = raw.iter().filter_map(ThemeData::parse).map(|theme| {
            let swatches = theme.swatches().map(|colour| {
                let swatch = div().size(px(14.)).rounded(px(4.)).border_1().border_color(t.border);
                swatch.bg(colour.unwrap_or(t.surface_3))
            });
            let selector = format!("page-theme-{}", theme.id);
            div()
                .debug_selector(move || selector.clone())
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(theme.name.clone())
                .child(div().flex().flex_none().gap(px(3.)).children(swatches))
        });
        let frame = self.frame.clone();
        let choose = Button::new("page-choose-theme")
            .debug_selector(|| "page-choose-theme".into())
            .xsmall()
            .label(t!("Choose theme"))
            .on_click(move |_, window, cx| settings::open(&frame, SettingsTab::Look, window, cx));
        Some(section(t!("Themes"), cx).children(rows).child(div().flex().child(choose)))
    }

    /// The file icon themes of an installed extension with a preview row and a "Use" button.
    fn file_icons(&self, one: &Extension, cx: &App) -> Option<Div> {
        let installed = themes::installed(cx).iter().find(|installed| installed.manifest.id == one.id)?;
        let raw = installed.manifest.contributes.get(FILE_ICONS).and_then(Value::as_array)?;
        let items: Vec<FileIconManifest> = raw.iter().filter_map(FileIconManifest::parse).collect();
        if items.is_empty() {
            return None;
        }
        let t = tokens(cx);
        let active_key = file_icons::chosen(cx).map(|entry| entry.key.as_str());
        let enabled = installed.enabled;
        let rows = items.into_iter().map(|item| {
            let key = format!("{}/{}", installed.manifest.id, item.id);
            let is_chosen = enabled && active_key == Some(key.as_str());
            let preview = file_icons::preview_images(&key, cx);
            let error = file_icons::preview_error(&key, cx).map(str::to_owned);
            let select_key = key.clone();
            let selector = format!("page-file-icons-{}", item.id);
            let button_id = format!("page-use-file-icons-{}", item.id);
            let button_selector = button_id.clone();
            let use_btn = Button::new(SharedString::from(button_id))
                .debug_selector(move || button_selector.clone())
                .xsmall()
                .when(!is_chosen, |btn| btn.primary())
                .label(if is_chosen { t!("In use") } else { t!("Use") })
                .disabled(!enabled || is_chosen)
                .on_click(move |_, _, cx| file_icons::choose(Some(&select_key), cx));
            div()
                .debug_selector(move || selector.clone())
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(item.name.clone())
                        .child(use_btn),
                )
                .children(preview.filter(|images| !images.is_empty()).map(|images| {
                    let row_selector = format!("page-file-icons-preview-{}", item.id);
                    div()
                        .debug_selector(move || row_selector.clone())
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.))
                        .p(px(10.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(t.border)
                        .bg(t.surface)
                        .children(images.into_iter().map(|image| {
                            img(image).size(px(20.)).flex_none().object_fit(ObjectFit::Contain)
                        }))
                }))
                .children(error.map(|err| div().text_size(text(12.)).text_color(t.danger).child(err)))
        });
        Some(section(t!("File icons"), cx).children(rows))
    }

    /// The languages of a language pack, each in its own words.
    fn languages(&self, one: &Extension, cx: &App) -> Option<Div> {
        let languages = self.store.read(cx).translations(&one.id, cx);
        if languages.is_empty() {
            return None;
        }
        let t = tokens(cx);
        let rows = languages.into_iter().map(|language| {
            let selector = format!("page-language-{}", language.language);
            div()
                .debug_selector(move || selector.clone())
                .flex()
                .items_center()
                .gap(px(8.))
                .child(language.name)
                .child(div().text_size(text(12.)).text_color(t.muted).child(language.language))
        });
        let choose = (one.enabled == Some(true)).then(|| {
            let frame = self.frame.clone();
            let button = Button::new("page-choose-language")
                .debug_selector(|| "page-choose-language".into())
                .xsmall()
                .label(t!("Choose language"))
                .on_click(move |_, window, cx| settings::open(&frame, SettingsTab::Look, window, cx));
            div().flex().child(button)
        });
        Some(section(t!("Languages"), cx).children(rows).children(choose))
    }

    /// Code extension status, contributed views/commands/decorations, and manifest errors.
    fn code_section(&self, one: &Extension, cx: &App) -> Option<Div> {
        let ext_host = self.frame.read(cx).ext_host.clone();
        let host = ext_host.read(cx);
        let manifest_error = host.manifest_error(&one.id).map(str::to_owned);
        if !one.code && manifest_error.is_none() {
            return None;
        }
        let t = tokens(cx);
        let mut out = section(t!("Features"), cx);

        if let Some(err) = manifest_error {
            return Some(
                out.child(
                    div()
                        .debug_selector(|| "page-manifest-error".into())
                        .text_size(text(12.5))
                        .text_color(t.danger)
                        .child(err),
                ),
            );
        }

        if !one.installed() {
            return Some(out.child(note(t!("Install to see the views and commands this extension adds."), cx)));
        }

        let enabled = one.enabled == Some(true);
        let state = host.state(&one.id);
        let blocked = host.auto_start_blocked(&one.id);
        let (state_label, state_color, state_error) = if !enabled {
            (t!("Disabled"), t.muted, None)
        } else {
            match &state {
                ExtState::Running => (t!("Running"), t.ok, None),
                ExtState::Starting => (t!("Starting…"), t.muted, None),
                ExtState::Idle => (t!("Stopped"), t.muted, None),
                ExtState::Failed(err) => (t!("Stopped"), t.danger, Some(err.clone())),
            }
        };
        let restart_btn = enabled.then(|| {
            let ext_host = ext_host.clone();
            let id = one.id.clone();
            Button::new("page-ext-restart")
                .debug_selector(|| "page-ext-restart".into())
                .xsmall()
                .label(t!("Restart"))
                .on_click(move |_, _, cx| ext_host.update(cx, |host, cx| host.restart(&id, cx)))
        });
        let servers = host.servers(&one.id).iter().map(|&port| {
            let address = format!("http://127.0.0.1:{port}");
            let name = format!("page-open-server-{port}");
            let (selector, opened) = (name.clone(), address.clone());
            let open = Button::new(SharedString::from(name))
                .debug_selector(move || selector.clone())
                .xsmall()
                .label(t!("Open"))
                .accessibility_label(t!("Open {address}", address))
                .on_click(move |_, _, cx| cx.open_url(&opened));
            div()
                .debug_selector(move || format!("page-server-{port}"))
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(text(12.))
                .child(div().flex_none().text_color(t.muted).child(t!("Open servers")))
                .child(div().flex_1().min_w_0().font_family(MONO_FONT).child(address))
                .child(div().flex_none().child(open))
        });
        let status_card = div()
            .debug_selector(|| "page-ext-state".into())
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(10.))
            .border_1()
            .border_color(t.border)
            .rounded(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(div().text_size(text(12.5)).font_weight(FontWeight::MEDIUM).text_color(state_color).child(state_label))
                    .children(restart_btn),
            )
            .children(state_error.map(|err| div().text_size(text(12.)).text_color(t.danger).child(err)))
            .when(blocked, |card| {
                card.child(div().text_size(text(11.5)).text_color(t.muted).child(t!("Automatic start is off because it kept stopping.")))
            })
            .children(servers);
        out = out.child(status_card);

        let contrib = host.contributions(&one.id).cloned().or_else(|| {
            let installed = themes::installed(cx).iter().find(|item| item.manifest.id == one.id)?;
            Contributions::read(&installed.manifest.contributes).ok().flatten()
        });
        if let Some(contrib) = contrib {
            if !contrib.views.is_empty() {
                let rows = contrib.views.iter().map(|view| {
                    let place = match view.place {
                        Place::Side => t!("Side bar"),
                        Place::Tab => t!("Tab"),
                    };
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .py(px(3.))
                        .text_size(text(12.5))
                        .child(Icon::new(icon_by_name(view.icon.as_deref())).size(px(14.)).text_color(t.muted))
                        .child(div().flex_1().min_w_0().truncate().child(view.title.clone()))
                        .child(div().flex_none().text_size(text(11.5)).text_color(t.muted).child(place))
                });
                out = out.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(div().text_size(text(12.)).font_weight(FontWeight::MEDIUM).text_color(t.text_2).child(t!("Views")))
                        .children(rows),
                );
            }
            if !contrib.commands.is_empty() {
                let rows = contrib.commands.iter().map(|cmd| {
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .py(px(3.))
                        .text_size(text(12.5))
                        .child(div().min_w_0().truncate().child(cmd.title.clone()))
                        .child(div().flex_none().font_family(MONO_FONT).text_size(text(11.5)).text_color(t.muted).child(cmd.id.clone()))
                });
                out = out.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(div().text_size(text(12.)).font_weight(FontWeight::MEDIUM).text_color(t.text_2).child(t!("Commands")))
                        .children(rows),
                );
            }
            if !contrib.decorations.is_empty() {
                let rows = contrib.decorations.iter().map(|one| {
                    div()
                        .debug_selector(|| format!("page-decoration-{}", one.id))
                        .py(px(3.))
                        .text_size(text(12.5))
                        .truncate()
                        .child(one.title.clone())
                });
                out = out.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(div().text_size(text(12.)).font_weight(FontWeight::MEDIUM).text_color(t.text_2).child(t!("Editor decorations")))
                        .children(rows),
                );
            }
        }
        Some(out)
    }

    /// Recent logs emitted by a code extension (last 200 entries), the newest at the bottom.
    fn logs_section(&self, one: &Extension, cx: &App) -> Option<Div> {
        let ext_host = self.frame.read(cx).ext_host.clone();
        let logs = ext_host.read(cx).logs(&one.id);
        if logs.is_empty() && !(one.code && one.installed()) {
            return None;
        }
        if logs.is_empty() {
            return Some(section(tc!("extension page", "Log"), cx).child(note(t!("Nothing logged yet."), cx)));
        }
        let t = tokens(cx);
        let button = |name: &'static str, label: &'static str| Button::new(name).debug_selector(move || name.into()).xsmall().label(label);
        let (host, id) = (ext_host.clone(), one.id.clone());
        let copy = button("page-logs-copy", t!("Copy")).on_click(move |_, _, cx| {
            let words = logs_text(&host.read(cx).logs(&id));
            cx.write_to_clipboard(ClipboardItem::new_string(words));
        });
        let id = one.id.clone();
        let clear = button("page-logs-clear", t!("Clear"))
            .on_click(move |_, _, cx| ext_host.update(cx, |host, cx| host.clear_logs(&id, cx)));
        let head = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(section_title(tc!("extension page", "Log"), cx).flex_1())
            .child(copy)
            .child(clear);
        let lines = logs.into_iter().map(|entry| {
            let (tag, color) = if entry.divider { ("", t.muted) } else { level_look(entry.level, cx) };
            div()
                .flex()
                .items_start()
                .gap(px(8.))
                .text_color(color)
                .child(div().flex_none().text_color(t.muted).child(entry.time))
                .when(!entry.divider, |line| line.child(div().flex_none().w(px(32.)).child(tag)))
                .child(div().flex_1().min_w_0().child(entry.text))
        });
        let content = div()
            .id("page-ext-logs")
            .debug_selector(|| "page-ext-logs".into())
            .flex()
            .flex_col()
            .gap(px(2.))
            .max_h(px(240.))
            .track_scroll(&self.log_scroll)
            .overflow_y_scroll()
            .p(px(10.))
            .rounded(px(8.))
            .border_1()
            .border_color(t.border)
            .bg(t.code_bg)
            .font_family(MONO_FONT)
            .text_size(text(11.5))
            .line_height(text(16.))
            .children(lines);
        Some(div().flex().flex_col().gap(px(8.)).child(head).child(content))
    }

    /// The settings belong to one extension. Those left save what was typed.
    fn sync_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let host = self.frame.read(cx).ext_host.clone();
        if host.read(cx).setting_specs(&self.id).is_empty() {
            self.settings = None;
        } else if self.settings.as_ref().is_none_or(|settings| settings.read(cx).ext() != self.id) {
            let id = self.id.clone();
            self.settings = Some(cx.new(|cx| ExtSettings::new(host, id, window, cx)));
        }
    }

    /// Follows the newest log entry, unless the user has scrolled up to read.
    fn follow_logs(&mut self, cx: &App) {
        let last = self.frame.read(cx).ext_host.read(cx).last_log(&self.id);
        if last == self.last_log {
            return;
        }
        let below = self.log_scroll.max_offset().y + self.log_scroll.offset().y;
        if self.last_log.is_none() || below < px(8.) {
            self.log_scroll.scroll_to_bottom();
        }
        self.last_log = last;
    }

    fn details(&self, one: &Extension, cx: &App) -> Div {
        let t = tokens(cx);
        let row = |name: &'static str, value: AnyElement| {
            div()
                .flex()
                .items_start()
                .gap(px(12.))
                .py(px(5.))
                .border_b_1()
                .border_color(t.border)
                .child(div().flex_none().w(px(72.)).text_color(t.muted).child(name))
                .child(div().flex_1().min_w_0().child(value))
        };
        let words = |words: &str| div().child(words.to_owned()).into_any_element();
        let homepage = one.homepage.clone().map(|url| {
            if !web_address(&url) {
                return words(&url);
            }
            let open = url.clone();
            div()
                .id("page-homepage")
                .debug_selector(|| "page-homepage".into())
                .role(Role::Link)
                .tab_index(0)
                .w_full()
                .truncate()
                .text_color(t.accent)
                .border_1()
                .border_color(transparent_black())
                .focus_visible(|link| link.border_color(t.accent))
                .cursor_pointer()
                .on_click(move |_, _, cx| cx.open_url(&open))
                .child(url)
                .into_any_element()
        });
        let files = supported_files(one, cx);
        // One just made says nothing of itself yet.
        if one.author.is_none() && one.publisher.is_none() && one.license.is_none() && homepage.is_none() && files.is_empty() {
            return div();
        }
        section(t!("Details"), cx)
            .gap(px(0.))
            .text_size(text(12.5))
            .children(one.author.as_deref().map(|author| row(t!("Author"), words(author))))
            .children(one.publisher.as_deref().map(|publisher| row(t!("Publisher"), words(publisher))))
            .children(one.license.as_deref().map(|license| row(t!("License"), words(license))))
            .children(homepage.map(|homepage| row(t!("Homepage"), homepage)))
            .children((!files.is_empty()).then(|| {
                let list = div().font_family(MONO_FONT).child(files.join(", ")).into_any_element();
                row(t!("Supported files"), list)
            }))
    }
}

fn section_title(title: &'static str, cx: &App) -> Div {
    div().text_size(text(13.)).font_weight(FontWeight::MEDIUM).text_color(tokens(cx).muted).child(title)
}

pub fn section(title: &'static str, cx: &App) -> Div {
    div().flex().flex_col().gap(px(8.)).child(section_title(title, cx))
}

fn level_look(level: Level, cx: &App) -> (&'static str, Rgba) {
    let t = tokens(cx);
    match level {
        Level::Info => ("INFO", t.text_2),
        Level::Warn => ("WARN", t.warn),
        Level::Error => ("ERR", t.danger),
    }
}

/// The logs as they are copied.
fn logs_text(logs: &[LogEntry]) -> String {
    let lines = logs.iter().map(|entry| match (entry.divider, entry.level) {
        (true, _) => format!("{} {}\n", entry.time, entry.text),
        (false, Level::Info) => format!("{} INFO {}\n", entry.time, entry.text),
        (false, Level::Warn) => format!("{} WARN {}\n", entry.time, entry.text),
        (false, Level::Error) => format!("{} ERROR {}\n", entry.time, entry.text),
    });
    lines.collect()
}

/// How an always-allowed origin is shown on the extension page: the address, and an optional faint note.
fn origin_label(origin: &str) -> (&str, Option<&'static str>) {
    if let Some(server) = origin.strip_prefix(baton_ext::origin::TCP) {
        (server, None)
    } else if let Some(host) = origin.strip_prefix(baton_ext::origin::DNS) {
        (host, Some(t!("(servers of this name)")))
    } else {
        (origin, None)
    }
}

fn note(words: &'static str, cx: &App) -> Div {
    div().text_size(text(12.5)).text_color(tokens(cx).muted).child(words)
}

impl Render for ExtensionPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens(cx);
        self.sync_settings(window, cx);
        if !std::mem::replace(&mut self.asked, true) {
            let store = self.store.clone();
            cx.defer(move |cx| store.update(cx, |store, cx| store.ensure_catalog(cx)));
        }
        let to_preview: Vec<_> =
            file_icons::entries(cx).iter().filter(|entry| entry.extension_id == self.id).cloned().collect();
        if !to_preview.is_empty() {
            cx.defer(move |cx| {
                for entry in &to_preview {
                    file_icons::ensure_preview(entry, cx);
                }
            });
        }
        self.follow_logs(cx);
        let state = self.store.read(cx);
        let page = div()
            .id("extension-page")
            .track_focus(&self.focus)
            .size_full()
            .track_scroll(&self.scroll)
            .overflow_y_scroll()
            .bg(t.bg)
            .text_color(t.text);
        let Some(one) = state.extension(&self.id, cx) else {
            let words = match (state.loading(), state.load_error()) {
                (true, _) => t!("Loading extensions…").to_owned(),
                (false, Some(error)) => error.to_owned(),
                (false, None) => t!("Couldn't find this extension.").to_owned(),
            };
            let words = div().p(px(24.)).text_size(text(13.)).text_color(t.muted).child(words);
            return page.child(words.debug_selector(|| "page-missing".into()));
        };
        let version = match &one.update {
            Some(next) => format!("v{} → v{next}", one.version),
            None => format!("v{}", one.version),
        };
        let head = div()
            .flex()
            .items_start()
            .gap(px(14.))
            .child(tile(&one, 56., cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().min_w_0().text_size(text(20.)).font_weight(FontWeight::SEMIBOLD).child(one.name.clone()))
                            .children(one.is_dev().then(|| dev_pill(cx).debug_selector(|| "page-dev".into()))),
                    )
                    .child(
                        div()
                            .text_size(text(12.5))
                            .text_color(t.muted)
                            .child(one.byline(&version)),
                    )
                    .child(self.actions(&one, cx)),
            );
        let selector = format!("page-{}", one.id);
        let version_notice = (!one.installed() || one.update.is_some()).then(|| one.baton_notice()).flatten();
        let body = div()
            .debug_selector(move || selector.clone())
            .flex()
            .flex_col()
            .gap(px(20.))
            .w_full()
            .max_w(px(760.))
            .p(px(20.))
            .child(head)
            .children(version_notice.map(|notice| {
                div()
                    .debug_selector(|| "page-version-notice".into())
                    .text_size(text(12.5))
                    .text_color(t.warn)
                    .child(notice)
            }))
            .children(problem(&self.store, "page-", &one.id, cx))
            .children(self.not_allowed(&one, cx))
            .children(one.description.clone().map(|words| div().text_size(text(13.5)).child(words)))
            .children(self.dev_folder(&one, cx))
            .children(self.settings.clone().filter(|_| one.enabled == Some(true)))
            .children(self.permissions(&one, cx))
            .children(self.origins(&one, cx))
            .children(self.code_section(&one, cx))
            .children(self.themes(&one, cx))
            .children(self.file_icons(&one, cx))
            .children(self.languages(&one, cx))
            .children(self.servers(&one, cx))
            .children(self.logs_section(&one, cx))
            .child(self.details(&one, cx));
        page.child(body)
    }
}

#[cfg(test)]
mod tests {
    use std::prelude::v1::test;

    use super::*;

    #[test]
    fn origin_label_formats_web_socket_and_dns_origins() {
        assert_eq!(origin_label("https://api.github.com"), ("https://api.github.com", None));
        assert_eq!(origin_label("tcp://db.example.com:5432"), ("db.example.com:5432", None));
        assert_eq!(
            origin_label("dns://cluster0.abcde.mongodb.net"),
            ("cluster0.abcde.mongodb.net", Some("(servers of this name)")),
        );
    }
}
