//! The extensions in the side bar, like VS Code's view: what is installed, what fits the open files and
//! the rest of the registry. What is shown and done is [`ExtensionsStore`]'s; the pages of single
//! extensions (`extension_page`) use the same small parts.

use std::collections::HashSet;

use gpui::{prelude::*, *};
use gpui_component::{
    Disableable as _, Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    spinner::Spinner,
};
use gpui_kit_assets::IconName;

use crate::{
    code::{Code, Doc},
    extension_dev,
    extensions_store::{Busy, Extension, ExtensionsStore},
    settings::{self, SettingsTab},
    shell_frame::Frame,
    shell_menu::{Trigger, icon_button, tip},
    shell_tabs::base_name,
    side_ui,
    theme::{text, tokens},
};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Section {
    Installed,
    Recommended,
    Browse,
}

impl Section {
    fn id(self) -> &'static str {
        match self {
            Self::Installed => "installed",
            Self::Recommended => "recommended",
            Self::Browse => "browse",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Installed => t!("Installed"),
            Self::Recommended => t!("Recommended"),
            Self::Browse => t!("Browse"),
        }
    }
}

/// The buttons in the head of the side bar.
pub fn head_buttons(frame: &Entity<Frame>, cx: &App) -> Div {
    let store = frame.read(cx).extensions.clone();
    let frame = frame.clone();
    let button = |id, icon: IconName, name: &'static str| icon_button(id, icon, 14., 24., cx).rounded(px(6.)).cursor_pointer().named(name).tab_index(0);
    let loading = frame.clone();
    div()
        .flex()
        .flex_none()
        .gap(px(2.))
        .child(
            button("extensions-load", IconName::Plus, t!("Load extension from folder"))
                .on_click(move |_, window, cx| extension_dev::pick_and_load(&loading, window, cx)),
        )
        .child(
            button("extensions-refresh", IconName::RefreshCw, t!("Refresh"))
                .on_click(move |_, _, cx| store.update(cx, |store, cx| store.refresh(cx))),
        )
        .child(
            button("extensions-settings", IconName::Settings, t!("Extension settings"))
                .on_click(move |_, window, cx| settings::open(&frame, SettingsTab::Extensions, window, cx)),
        )
}

/// The square that stands for an extension.
pub fn tile(one: &Extension, side: f32, cx: &App) -> Div {
    let t = tokens(cx);
    let (icon, color) = if one.servers {
        (IconName::Braces, t.accent)
    } else if one.code {
        (IconName::Plug, t.accent)
    } else if one.themes {
        (IconName::Palette, t.brand)
    } else if one.file_icons {
        (IconName::Files, t.ok)
    } else if one.translations {
        (IconName::Languages, t.accent)
    } else {
        (IconName::Braces, t.accent)
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(side))
        .rounded(px(side / 5.))
        .bg(t.surface_3)
        .text_color(color)
        .child(Icon::new(icon).size(px(side * 0.55)))
}

/// Tells an extension that its author is working on from the others.
pub fn dev_pill(cx: &App) -> Div {
    let t = tokens(cx);
    div()
        .flex_none()
        .px(px(6.))
        .rounded_full()
        .bg(t.accent_soft)
        .text_color(t.accent)
        .text_size(text(10.5))
        .line_height(text(16.))
        .font_weight(FontWeight::MEDIUM)
        .child(t!("Dev"))
}

/// What is being done, in the place of the buttons.
pub fn progress(busy: Busy, cx: &App) -> Div {
    let t = tokens(cx);
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(5.))
        .text_size(text(11.5))
        .text_color(t.muted)
        .child(Spinner::new().xsmall())
        .child(busy.label())
}

/// A button that installs, or installs the newer version.
pub fn install_button(store: &Entity<ExtensionsStore>, prefix: &str, one: &Extension, cx: &App) -> Button {
    let (action, label) = match one.installed() {
        true => ("update", t!("Update")),
        false => ("install", t!("Install")),
    };
    let name = format!("{prefix}{action}-{}", one.id);
    let (selector, store, id) = (name.clone(), store.clone(), one.id.clone());
    let blocked_version = one.baton_notice().is_some();
    Button::new(SharedString::from(name))
        .debug_selector(move || selector.clone())
        .xsmall()
        .primary()
        .label(label)
        .disabled(store.read(cx).busy(&one.id).is_some() || blocked_version)
        .on_click(move |_, window, cx| store.update(cx, |store, cx| store.install(&id, window, cx)))
}

/// Why something failed or can't be done, with what can be tried.
pub fn problem(store: &Entity<ExtensionsStore>, prefix: &str, id: &str, cx: &App) -> Option<Div> {
    let t = tokens(cx);
    let state = store.read(cx);
    let (words, color, action, label) = match state.failure(id) {
        Some(failure) => (failure.text.clone(), t.danger, "retry", failure.retry.as_ref().map(|_| t!("Try again"))),
        None => (state.blocked(id)?.to_owned(), t.warn, "recheck", Some(t!("Check again"))),
    };
    let button = label.map(|label| {
        let name = format!("{prefix}{action}-{id}");
        let (selector, store, id) = (name.clone(), store.clone(), id.to_owned());
        Button::new(SharedString::from(name))
            .debug_selector(move || selector.clone())
            .xsmall()
            .label(label)
            .disabled(store.read(cx).busy(&id).is_some())
            .on_click(move |_, window, cx| {
                store.update(cx, |store, cx| match action {
                    "retry" => store.retry(&id, window, cx),
                    _ => store.check(&id, cx),
                })
            })
    });
    let selector = format!("{prefix}problem-{id}");
    let column = div().flex().flex_col().items_start().gap(px(4.)).text_size(text(11.5)).text_color(color);
    // Keeps a click on the button from opening the row it may be in.
    let held = button.map(|button| div().on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).child(button));
    Some(column.debug_selector(move || selector.clone()).child(div().w_full().child(words)).children(held))
}

/// Said of an installed extension that requests more than it was allowed.
pub const NOT_ALLOWED: &str = mark!("Some permissions aren't allowed");

/// Removes an extension that is being made; its folder stays.
pub const UNLIST: &str = mark!("Remove from list");

/// The gear of an installed extension.
fn manage(store: &Entity<ExtensionsStore>, one: &Extension, cx: &App) -> impl IntoElement + use<> {
    let t = tokens(cx);
    let (store, id, enabled) = (store.clone(), one.id.clone(), one.enabled == Some(true));
    let mut button = Trigger::new(SharedString::from(format!("manage-{}", one.id)))
        .size(px(22.))
        .rounded(px(6.))
        .justify_center()
        .text_color(t.muted)
        .cursor_pointer();
    button.hovered = Some((t.surface_3.into(), t.text.into()));
    button
        .named(t!("Manage {name}", name = one.name))
        .tab_index(0)
        .child(Icon::new(IconName::Settings).size(px(13.)))
        .dropdown_menu(move |menu, _, cx| manage_menu(menu, &store, &id, enabled, cx))
}

/// What a menu entry does to the extension with this id.
type Act = Box<dyn Fn(&mut ExtensionsStore, &str, &mut Window, &mut Context<ExtensionsStore>)>;

fn manage_menu(menu: PopupMenu, store: &Entity<ExtensionsStore>, id: &str, enabled: bool, cx: &App) -> PopupMenu {
    let state = store.read(cx);
    let (installable, removable) = (state.installable(id), state.removable(id));
    let dev = state.extension(id, cx).is_some_and(|one| one.is_dev());
    let item = |label: &'static str, run: Act| {
        let (store, id) = (store.clone(), id.to_owned());
        PopupMenuItem::new(label).on_click(move |_, window, cx| store.update(cx, |store, cx| run(store, &id, window, cx)))
    };
    let toggle = if enabled { t!("Disable") } else { t!("Enable") };
    let mut menu = menu.min_w(px(160.)).item(item(toggle, Box::new(|store, id, _, cx| store.toggle(id, cx))));
    if dev {
        menu = menu.item(item(t!("Reload"), Box::new(|store, id, _, cx| store.reload_dev(id, cx))));
    }
    if !installable.is_empty() {
        let run = move |store: &mut ExtensionsStore, id: &str, window: &mut Window, cx: &mut Context<ExtensionsStore>| {
            store.download(id, installable.clone(), window, cx)
        };
        menu = menu.item(item(t!("Install language server"), Box::new(run)));
    }
    if !removable.is_empty() {
        let run = move |store: &mut ExtensionsStore, id: &str, _: &mut Window, cx: &mut Context<ExtensionsStore>| {
            store.remove_servers(id, removable.clone(), cx)
        };
        menu = menu.item(item(t!("Delete language server"), Box::new(run)));
    }
    let remove = if dev { baton_i18n::text(UNLIST) } else { t!("Uninstall") };
    menu.separator().item(item(remove, Box::new(|store, id, _, cx| store.uninstall(id, cx))))
}

/// The names of the files that are open in the selected folder, in their order.
fn open_files(code: &Code) -> Vec<String> {
    let docs = code.docs().iter().filter(|open| !open.doc.is_virtual());
    docs.map(|open| base_name(&open.doc.path).to_owned()).collect()
}

pub struct ExtensionsView {
    store: Entity<ExtensionsStore>,
    code: Entity<Code>,
    search: Entity<InputState>,
    /// Folded sections.
    closed: HashSet<Section>,
    files: Vec<String>,
    /// Whether the list was asked for, which happens when the view is first drawn.
    asked: bool,
    scroll: ScrollHandle,
    #[cfg(test)]
    pub renders: usize,
    _subscriptions: [Subscription; 3],
}

impl ExtensionsView {
    pub fn new(store: Entity<ExtensionsStore>, code: Entity<Code>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Search extensions")));
        let subscriptions = [
            cx.observe(&store, |_, _, cx| cx.notify()),
            cx.observe(&code, |this, code, cx| {
                let files = open_files(code.read(cx));
                if files != this.files {
                    this.files = files;
                    cx.notify();
                }
            }),
            cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
        ];
        let files = open_files(code.read(cx));
        Self {
            store,
            code,
            search,
            closed: HashSet::new(),
            files,
            asked: false,
            scroll: ScrollHandle::new(),
            #[cfg(test)]
            renders: 0,
            _subscriptions: subscriptions,
        }
    }

    /// Gives the keyboard to the search box.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |search, cx| search.focus(window, cx));
    }

    fn open(&mut self, id: &str, cx: &mut Context<Self>) {
        self.code.update(cx, |code, cx| match code.folder() {
            Some(_) => code.open(Doc::extension(id), None, cx),
            None => code.problem(t!("Open a folder to see extension details."), cx),
        });
    }

    fn row(&self, section: Section, one: &Extension, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let t = tokens(cx);
        let state = self.store.read(cx);
        let busy = state.busy(&one.id);
        let off = one.enabled == Some(false);
        let selector = format!("{}-{}", section.id(), one.id);
        let id = one.id.clone();
        let publisher = one.publisher.as_ref().map(|publisher| format!("{publisher} · "));
        // Ahead of the rest, so that a narrow side bar cuts the version off and not this.
        let state_words = if off { t!("Disabled · ") } else { "" };
        let version = format!("{state_words}{}v{}", publisher.unwrap_or_default(), one.version);
        let actions = match busy {
            Some(busy) => progress(busy, cx).into_any_element(),
            None => {
                let update = !one.installed() || one.update.is_some();
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(4.))
                    .children(update.then(|| install_button(&self.store, "", one, cx)))
                    .children(one.installed().then(|| manage(&self.store, one, cx)))
                    .into_any_element()
            }
        };
        let line = |words: String| div().w_full().truncate().child(words);
        let version_notice = (!one.installed() || one.update.is_some()).then(|| one.baton_notice()).flatten();
        let name = line(one.name.clone()).text_size(text(13.)).font_weight(FontWeight::MEDIUM);
        let name = self.marked_name(one, name, cx);
        let words = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap(px(2.))
            .child(
                div()
                    .when(off, |d| d.opacity(0.55))
                    .child(name)
                    .children(one.description.clone().map(|words| line(words).text_size(text(12.)).text_color(t.text_2))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .min_h(px(22.))
                    .child(div().flex_1().min_w_0().truncate().text_size(text(11.5)).text_color(t.muted).child(version))
                    // Keeps a click on a button from opening the row.
                    .child(div().flex_none().on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).child(actions)),
            )
            .children(version_notice.map(|notice| {
                let notice_sel = format!("version-notice-{}", one.id);
                div()
                    .debug_selector(move || notice_sel.clone())
                    .text_size(text(11.5))
                    .text_color(t.warn)
                    .child(notice)
            }))
            .children(problem(&self.store, "", &one.id, cx));
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .role(Role::Button)
            .aria_label(one.name.clone())
            .tab_index(0)
            .flex()
            .flex_none()
            .items_start()
            .gap(px(8.))
            .px(px(8.))
            .py(px(6.))
            .border_1()
            .border_color(transparent_black())
            .focus_visible(|row| row.border_color(t.accent))
            .hover(|row| row.bg(t.hover))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| this.open(&id, cx)))
            .child(tile(one, 32., cx).mt(px(2.)).when(off, |d| d.opacity(0.55)))
            .child(words)
    }

    /// The name with the marks of an extension that is being made or isn't allowed all it requests.
    fn marked_name(&self, one: &Extension, name: Div, cx: &App) -> Div {
        let store = self.store.read(cx);
        let problem = store.dev_problem(&one.id, cx).map(|words| ("dev-problem", words));
        let not_allowed = !store.not_allowed(&one.id, cx).is_empty();
        let not_allowed = not_allowed.then(|| ("permission-problem", baton_i18n::text(NOT_ALLOWED).to_owned()));
        if !one.is_dev() && not_allowed.is_none() {
            return name;
        }
        let t = tokens(cx);
        let pill = format!("dev-{}", one.id);
        let marks = problem.into_iter().chain(not_allowed).map(|(mark, words)| {
            let selector = format!("{mark}-{}", one.id);
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .role(Role::Image)
                .aria_label(words.clone())
                .flex_none()
                .text_color(t.warn)
                .tooltip(tip(words))
                .child(Icon::new(IconName::TriangleAlert).size(px(13.)))
        });
        div()
            .flex()
            .items_center()
            .gap(px(5.))
            // Takes only as much as the name needs, so that the marks follow it.
            .child(name.w_auto().min_w_0())
            .children(one.is_dev().then(|| dev_pill(cx).debug_selector(move || pill.clone())))
            .children(marks)
    }

    fn head(&self, section: Section, count: usize, updates: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let t = tokens(cx);
        let open = !self.closed.contains(&section);
        let selector = format!("section-{}", section.id());
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .role(Role::Button)
            .aria_expanded(open)
            .aria_label(tn!(count, "{title}, {n} item", "{title}, {n} items", title = section.title()))
            .tab_index(0)
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .h(px(24.))
            .px(px(6.))
            .border_1()
            .border_color(transparent_black())
            .focus_visible(|row| row.border_color(t.accent))
            .hover(|row| row.bg(t.hover))
            .cursor_pointer()
            .text_size(text(11.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(t.text_2)
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.closed.remove(&section) {
                    this.closed.insert(section);
                }
                cx.notify();
            }))
            .child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).flex_none().size(px(12.)))
            .child(section.title())
            .child(div().px(px(5.)).rounded_full().bg(t.surface_3).child(count.to_string()))
            .when(updates > 0, |head| {
                let words = div().min_w_0().truncate().text_color(t.accent).child(tn!(updates, "{n} update", "{n} updates"));
                head.child(words.debug_selector(|| "updates-count".into()))
            })
    }

    /// The sections, or while searching the matches.
    fn list(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let state = self.store.read(cx);
        let installed = state.installed(cx);
        let available = state.available(cx);
        let (loading, load_error) = (state.loading(), state.load_error().map(str::to_owned));
        let listed = state.entries(cx).is_some();
        let installed_error = state.installed_error().map(str::to_owned);
        let t = tokens(cx);
        let note = |name: &'static str, words: String| {
            side_ui::note(words, t.muted).debug_selector(move || name.into()).into_any_element()
        };
        let mut children = Vec::new();
        if let Some(error) = installed_error {
            children.push(note("installed-error", t!("Couldn't read the installed extensions: {error}", error)));
        }
        // After an error the last list stays, so what it has can still be looked at.
        if let Some(error) = load_error {
            let store = self.store.clone();
            let again = Button::new("list-retry")
                .debug_selector(|| "list-retry".into())
                .xsmall()
                .label(t!("Try again"))
                .on_click(move |_, _, cx| store.update(cx, |store, cx| store.fetch(cx)));
            let column = div().flex().flex_col().flex_none().items_start().gap(px(4.)).px(px(12.)).py(px(6.));
            let words = div().w_full().text_size(text(12.)).text_color(t.danger).child(error);
            children.push(column.debug_selector(|| "load-error".into()).child(words).child(again).into_any_element());
        }
        let loading = (loading && !listed).then(|| note("list-loading", t!("Loading extensions…").into()));
        if !query.is_empty() {
            let found: Vec<_> = installed.iter().map(|one| (Section::Installed, one))
                .chain(available.iter().map(|one| (Section::Browse, one)))
                .filter(|(_, one)| one.matches(&query))
                .collect();
            let nothing = found.is_empty() && loading.is_none();
            children.extend(found.into_iter().map(|(section, one)| self.row(section, one, cx).into_any_element()));
            children.extend(loading);
            if nothing {
                children.push(note("list-none", t!("No results.").into()));
            }
            return children;
        }
        let (recommended, rest): (Vec<_>, Vec<_>) = available.iter().partition(|one| one.recommended_for(&self.files));
        let updates = installed.iter().filter(|one| one.update.is_some()).count();
        children.push(self.head(Section::Installed, installed.len(), updates, cx).into_any_element());
        if !self.closed.contains(&Section::Installed) {
            if installed.is_empty() {
                children.push(note("installed-none", t!("No extensions installed.").into()));
            }
            children.extend(installed.iter().map(|one| self.row(Section::Installed, one, cx).into_any_element()));
        }
        if !recommended.is_empty() {
            children.push(self.head(Section::Recommended, recommended.len(), 0, cx).into_any_element());
            if !self.closed.contains(&Section::Recommended) {
                children.extend(recommended.iter().map(|one| self.row(Section::Recommended, one, cx).into_any_element()));
            }
        }
        children.push(self.head(Section::Browse, rest.len(), 0, cx).into_any_element());
        if !self.closed.contains(&Section::Browse) {
            children.extend(rest.iter().map(|one| self.row(Section::Browse, one, cx).into_any_element()));
            match loading {
                Some(loading) => children.push(loading),
                None if listed && available.is_empty() => {
                    let words = match installed.is_empty() {
                        true => t!("No extensions available."),
                        false => t!("Everything is installed."),
                    };
                    children.push(note("list-empty", words.into()));
                }
                None => {}
            }
        }
        children
    }
}

impl Render for ExtensionsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.renders += 1;
        }
        let t = tokens(cx);
        if !std::mem::replace(&mut self.asked, true) {
            let store = self.store.clone();
            cx.defer(move |cx| store.update(cx, |store, cx| store.ensure_catalog(cx)));
        }
        let root = div().flex().flex_col().size_full().bg(t.sidebar).text_color(t.text);
        if !self.store.read(cx).connected() {
            return root.child(side_ui::note(t!("Extensions can't be installed in the demo."), t.muted));
        }
        let search = Input::new(&self.search)
            .small()
            .focus_bordered(false)
            .prefix(Icon::new(IconName::Search).size(px(13.)).text_color(t.muted));
        let children = self.list(cx);
        root.child(div().flex_none().p(px(8.)).child(search)).child(
            div()
                .id("extensions-list")
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .track_scroll(&self.scroll)
                .overflow_y_scroll()
                .pb(px(8.))
                .children(children),
        )
    }
}

#[cfg(test)]
#[path = "extensions_panel_tests.rs"]
pub mod tests;
