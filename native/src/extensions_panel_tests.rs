//! The extensions view, the pages and the settings' tab against a pretend backend, in the whole window.

use std::{cell::RefCell, prelude::v1::test, rc::Rc};

use baton_bridge::{Ask, ExtEvent, Work};
use baton_core::{
    extensions::{InstalledExtension, Registry, RegistryEntry},
    lang_servers::{ServerSource, ServerSpec, ServerStatus},
};
use baton_ext::permissions::Permissions;
use gpui::{Modifiers, TestAppContext, VisualTestContext, size};
use gpui_component::{Root, WindowExt as _};
use serde_json::json;

use super::*;
use crate::{
    code::tests::TempFolder,
    ext_host::tests::FakeExtApi,
    extensions_store::{DEFAULT_REGISTRY, ExtensionsApi, REGISTRY, ServersChanged},
    panes::Zone,
    prefs::Prefs,
    settings::OpenSettings,
    shell_demo::sample,
    shell_frame::SideView,
    shell_menu,
    shell_saved::Saved,
    store::{Store, tests::Later},
    store_api::Reply,
    themes::{self, tests::extension},
};

type Done = Later<Result<(), String>>;

#[derive(Default)]
pub struct FakeApi {
    pub calls: RefCell<Vec<String>>,
    registries: RefCell<Vec<Later<Result<Registry, String>>>>,
    /// Changes that wait for an answer, oldest first.
    changes: RefCell<Vec<Done>>,
    pub installed: RefCell<Vec<InstalledExtension>>,
    pub files: RefCell<std::collections::HashMap<(String, String), String>>,
    servers: RefCell<Vec<ServerStatus>>,
    /// What waits for an answer, oldest first: the folder or the id with its reply.
    pub loads: RefCell<Vec<Later<Result<String, String>>>>,
    pub syncs: RefCell<Vec<Later<Result<bool, String>>>>,
    pub creates: RefCell<Vec<Later<Result<String, String>>>>,
}

impl FakeApi {
    fn change(&self, call: String) -> Reply<Result<(), String>> {
        self.calls.borrow_mut().push(call);
        let reply = Done::new();
        self.changes.borrow_mut().push(reply.clone());
        Box::pin(reply)
    }

    fn ask<T: Clone>(&self, call: String, waiting: &RefCell<Vec<Later<T>>>) -> Later<T> {
        self.calls.borrow_mut().push(call);
        let reply = Later::new();
        waiting.borrow_mut().push(reply.clone());
        reply
    }

    pub fn take_calls(&self) -> Vec<String> {
        std::mem::take(&mut *self.calls.borrow_mut())
    }
}

impl ExtensionsApi for FakeApi {
    fn registry(&self, url: String) -> Reply<Result<Registry, String>> {
        self.calls.borrow_mut().push(format!("registry {url}"));
        let reply = Later::new();
        self.registries.borrow_mut().push(reply.clone());
        Box::pin(reply)
    }
    fn install(&self, url: String, id: String) -> Reply<Result<(), String>> {
        assert_eq!(url, DEFAULT_REGISTRY);
        self.change(format!("install {id}"))
    }
    fn load_dev(&self, folder: String) -> Reply<Result<String, String>> {
        Box::pin(self.ask(format!("load {folder}"), &self.loads))
    }
    fn sync_dev(&self, id: String) -> Reply<Result<bool, String>> {
        Box::pin(self.ask(format!("sync {id}"), &self.syncs))
    }
    fn create(&self, parent: String, id: String, name: String) -> Reply<Result<String, String>> {
        Box::pin(self.ask(format!("create {parent} {id} {name}"), &self.creates))
    }
    fn uninstall(&self, id: String) -> Reply<Result<(), String>> {
        self.change(format!("uninstall {id}"))
    }
    fn enable(&self, id: String, enabled: bool) -> Reply<Result<(), String>> {
        self.change(format!("enable {id} {enabled}"))
    }
    fn grant(&self, id: String, granted: Permissions) -> Reply<Result<(), String>> {
        self.change(format!("grant {id} {}", serde_json::Value::Object(granted.to_map())))
    }
    fn forget_origin(&self, id: String, origin: String) -> Reply<Result<(), String>> {
        self.change(format!("forget {id} {origin}"))
    }
    fn installed(&self) -> Reply<Result<Vec<InstalledExtension>, String>> {
        let list = self.installed.borrow().clone();
        Box::pin(async move { Ok(list) })
    }
    fn read_file(&self, id: String, path: String) -> Reply<Result<String, String>> {
        let found = self.files.borrow().get(&(id, path)).cloned();
        Box::pin(async move { found.ok_or_else(|| "Couldn't find the file.".to_owned()) })
    }
    fn servers(&self) -> Reply<Result<Vec<ServerStatus>, String>> {
        let list = self.servers.borrow().clone();
        Box::pin(async move { Ok(list) })
    }
    fn install_server(&self, extension: String, server: String) -> Reply<Result<(), String>> {
        self.change(format!("install server {extension}/{server}"))
    }
    fn uninstall_server(&self, extension: String, server: String) -> Reply<Result<(), String>> {
        self.change(format!("uninstall server {extension}/{server}"))
    }
}

fn spec() -> serde_json::Value {
    json!({
        "id": "rust-analyzer",
        "name": "rust-analyzer",
        "languages": [{ "id": "rust", "extensions": [".rs"], "filenames": [] }],
        "command": { "program": "rust-analyzer" },
        "install": { "npm": { "packages": { "rust-analyzer-bin": "1.2.3" }, "bin": "rust-analyzer" } }
    })
}

/// The extension with a language server, as it is when installed.
fn rust() -> InstalledExtension {
    let manifest = json!({
        "id": "lang-rust", "name": "Rust", "version": "1.0.0", "publisher": "baton",
        "description": "Rust language server", "author": "rust-lang", "license": "MIT",
        "homepage": "https://rust-analyzer.github.io",
        "contributes": { "languageServers": [spec()] }
    });
    InstalledExtension { manifest: serde_json::from_value(manifest).unwrap(), enabled: true, installed_at: 1, source: String::new(), granted: Default::default(), origins: Default::default() }
}

fn server(source: ServerSource) -> ServerStatus {
    let spec: ServerSpec = serde_json::from_value(spec()).unwrap();
    let size = Some(3 * 1024 * 1024);
    ServerStatus { extension: "lang-rust".into(), spec, enabled: true, source, can_install: true, blocked: None, size }
}

fn own(version: &str, outdated: bool) -> ServerSource {
    ServerSource::Installed { version: version.into(), outdated }
}

/// The repository's own list, with one made-up language server instead of the real ones, so the list
/// fits in the window however many there are.
fn registry() -> Registry {
    let mut registry: Registry = serde_json::from_str(include_str!("../../extensions/index.json")).unwrap();
    let rust: RegistryEntry = serde_json::from_value(json!({
        "id": "lang-rust", "name": "Rust", "version": "1.0.0", "publisher": "baton",
        "description": "Rust language server", "kinds": ["languageServers"],
        "keywords": ["rust", ".rs", "Cargo.toml"], "files": []
    }))
    .unwrap();
    registry.extensions.retain(|entry| !entry.id.starts_with("lsp-"));
    registry.extensions.push(rust);
    registry
}

pub struct App<'a> {
    pub api: Rc<FakeApi>,
    pub frame: Entity<Frame>,
    /// What `ServersChanged` said, each time.
    changed: Rc<RefCell<Vec<usize>>>,
    pub folder: TempFolder,
    pub cx: &'a mut VisualTestContext,
}

/// The window with a folder (or without), the backend connected and nothing answered yet.
pub fn open<'a>(name: &str, folder_open: bool, installed: Vec<InstalledExtension>, cx: &'a mut TestAppContext) -> App<'a> {
    cx.update(gpui_component::init);
    let folder = TempFolder::new(name, &[("main.rs", "fn main() {}\n")]);
    let mut state = sample();
    let old = state.workspace.replace(folder.path().to_owned()).unwrap();
    state.workspaces.iter_mut().filter(|path| **path == old).for_each(|path| *path = folder.path().to_owned());
    state.sessions.iter_mut().filter(|s| s.cwd == old).for_each(|s| s.cwd = folder.path().to_owned());
    if !folder_open {
        state.workspace = None;
    }
    let store = cx.new(|_| Store::offline(state));
    let frame = cx.new(|cx| Frame::new(store, Saved::default(), None, cx));
    let api = Rc::new(FakeApi::default());
    *api.installed.borrow_mut() = installed;
    let changed = Rc::new(RefCell::new(Vec::new()));
    cx.update(|cx| {
        shell_menu::install_with(&frame, false, cx);
        let extensions = frame.read(cx).extensions.clone();
        let changed = changed.clone();
        cx.subscribe(&extensions, move |_, ServersChanged(servers), _| changed.borrow_mut().push(servers.len())).detach();
        extensions.update(cx, |extensions, cx| extensions.connect(api.clone(), cx));
    });
    let (_, cx) = cx.add_window_view(|window, cx| {
        let shell = crate::shell::test_view(frame.clone(), window, cx);
        Root::new(shell, window, cx)
    });
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(1400.), px(1600.)));
    cx.run_until_parked();
    App { api, frame, changed, folder, cx }
}

impl App<'_> {
    pub fn shown(&mut self, selector: &str) -> bool {
        self.cx.debug_bounds(selector.to_owned().leak()).is_some()
    }

    #[track_caller]
    pub fn click(&mut self, selector: &str) {
        let selector: &'static str = selector.to_owned().leak();
        let place = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} isn't there")).center();
        self.cx.simulate_click(place, Modifiers::default());
        self.cx.run_until_parked();
    }

    pub fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.cx.run_until_parked();
    }

    /// Presses the dialog's "Install", which comes after "Cancel" where the focus starts.
    pub fn agree(&mut self) {
        self.keys("tab");
        crate::dialog_keys::press_enter(self.cx);
    }

    pub fn show_view(&mut self) {
        self.frame.update(self.cx, |frame, cx| frame.go_to_side(SideView::Extensions, cx));
        self.cx.run_until_parked();
    }

    /// The view, with the list there.
    pub fn with_list(&mut self) {
        self.show_view();
        self.answer_list(Ok(registry()));
        self.api.take_calls();
    }

    pub fn answer_list(&mut self, list: Result<Registry, String>) {
        self.api.registries.borrow().last().unwrap().give(list);
        self.cx.run_until_parked();
    }

    /// Answers the change that waits longest.
    #[track_caller]
    pub fn finish(&mut self, result: Result<(), String>) {
        assert!(!self.api.changes.borrow().is_empty(), "nothing waits");
        self.api.changes.borrow_mut().remove(0).give(result);
        self.cx.run_until_parked();
    }

    pub fn dialog(&mut self) -> bool {
        self.cx.update(|window, cx| window.has_active_dialog(cx))
    }

    pub fn busy(&mut self, id: &str) -> Option<Busy> {
        self.frame.read_with(self.cx, |frame, cx| frame.extensions.read(cx).busy(id))
    }

    fn open_file(&mut self, path: &str) {
        let code = self.frame.read_with(self.cx, |frame, _| frame.code.clone());
        code.update(self.cx, |code, cx| code.open(Doc::file(path), None, cx));
        self.cx.run_until_parked();
    }

    pub fn front(&mut self) -> Option<Doc> {
        self.frame.read_with(self.cx, |frame, cx| frame.code.read(cx).front().cloned())
    }

    /// Installs `lang-rust` up to the point where its server is looked at.
    fn install_rust(&mut self, source: ServerSource, blocked: Option<&str>) {
        self.click("install-lang-rust");
        assert_eq!(self.api.take_calls(), ["install lang-rust"]);
        assert_eq!(self.busy("lang-rust"), Some(Busy::Install));
        *self.api.installed.borrow_mut() = vec![rust()];
        let mut status = server(source);
        status.blocked = blocked.map(str::to_owned);
        status.can_install = blocked.is_none();
        *self.api.servers.borrow_mut() = vec![status];
        self.finish(Ok(()));
    }
}

#[gpui::test]
fn the_list_is_fetched_when_first_shown_and_sorted_into_sections(cx: &mut TestAppContext) {
    let mut old = extension("theme-nord");
    old.manifest.version = "0.9.0".into();
    let mut app = open("ext-sections", true, vec![old, extension("lang-go")], cx);
    assert!(app.api.take_calls().is_empty(), "what is installed is read without the list");
    assert_eq!(*app.changed.borrow(), [0]);

    app.show_view();
    assert_eq!(app.api.take_calls(), [format!("registry {DEFAULT_REGISTRY}")]);
    assert!(app.shown("list-loading") && app.shown("installed-theme-nord") && !app.shown("installed-lang-go"));
    app.answer_list(Ok(registry()));
    assert!(!app.shown("list-loading") && app.shown("updates-count") && app.shown("update-theme-nord"));
    assert!(app.shown("browse-theme-dracula") && app.shown("browse-lang-rust") && !app.shown("browse-theme-nord"));
    assert!(!app.shown("browse-lang-go"), "grammars are of no use here");
    assert!(!app.shown("section-recommended"));

    app.open_file("main.rs");
    assert!(app.shown("section-recommended") && app.shown("recommended-lang-rust") && !app.shown("browse-lang-rust"));
    app.click("section-browse");
    assert!(!app.shown("browse-theme-dracula") && app.shown("recommended-lang-rust"));
    app.click("section-browse");

    // Hidden and shown again, nothing is fetched.
    app.frame.update(app.cx, |frame, cx| frame.toggle_side(cx));
    app.cx.run_until_parked();
    app.show_view();
    assert!(app.api.take_calls().is_empty());
}

#[gpui::test]
fn search_goes_by_name_description_publisher_and_keywords(cx: &mut TestAppContext) {
    let mut app = open("ext-search", true, vec![extension("theme-nord")], cx);
    app.with_list();
    // The view was given the keys, which its search box has.
    app.cx.simulate_input("CARGO.toml");
    app.cx.run_until_parked();
    assert!(app.shown("browse-lang-rust") && !app.shown("installed-theme-nord") && !app.shown("section-installed"));
    app.keys("secondary-a");
    app.cx.simulate_input("theme");
    app.cx.run_until_parked();
    assert!(app.shown("installed-theme-nord") && app.shown("browse-theme-dracula") && !app.shown("browse-lang-rust"));
    assert!(app.cx.debug_bounds("installed-theme-nord").unwrap().top() < app.cx.debug_bounds("browse-theme-dracula").unwrap().top());
    app.keys("secondary-a");
    app.cx.simulate_input("zzz");
    app.cx.run_until_parked();
    assert!(app.shown("list-none"));
}

#[gpui::test]
fn offline_the_installed_ones_can_still_be_used(cx: &mut TestAppContext) {
    let mut app = open("ext-offline", true, vec![extension("theme-nord")], cx);
    app.show_view();
    app.answer_list(Err("연결할 수 없어요.".into()));
    assert!(app.shown("load-error") && app.shown("installed-theme-nord") && app.shown("manage-theme-nord"));
    assert!(!app.shown("list-loading") && !app.shown("list-empty"));

    app.click("list-retry");
    assert!(app.shown("list-loading") && !app.shown("load-error"));
    app.answer_list(Ok(registry()));
    assert!(app.shown("browse-theme-dracula") && !app.shown("load-error"));

    app.click("extensions-refresh");
    app.answer_list(Err("연결할 수 없어요.".into()));
    assert!(app.shown("load-error") && app.shown("browse-theme-dracula"), "the last list stays");
    app.click("extensions-settings");
    assert!(app.dialog());
}

#[gpui::test]
fn a_theme_is_installed_updated_turned_off_and_removed(cx: &mut TestAppContext) {
    let mut app = open("ext-theme", true, Vec::new(), cx);
    app.with_list();

    app.click("install-theme-nord");
    assert!(!app.shown("install-theme-nord"), "one at a time");
    assert_eq!(app.api.take_calls(), ["install theme-nord"]);
    app.finish(Err("파일 크기가 달라요".into()));
    assert!(app.shown("problem-theme-nord") && app.shown("install-theme-nord"));

    app.click("retry-theme-nord");
    let mut old = extension("theme-nord");
    old.manifest.version = "0.9.0".into();
    *app.api.installed.borrow_mut() = vec![old];
    app.finish(Ok(()));
    assert!(!app.shown("problem-theme-nord") && app.shown("installed-theme-nord") && !app.dialog());
    assert_eq!(app.cx.update(|_, cx| themes::entries(cx).len()), 1);

    app.click("update-theme-nord");
    *app.api.installed.borrow_mut() = vec![extension("theme-nord")];
    app.finish(Ok(()));
    assert!(!app.shown("update-theme-nord"));
    app.api.take_calls();

    // The menu of the gear: turn off or on, and delete.
    app.click("manage-theme-nord");
    app.keys("down enter");
    app.api.installed.borrow_mut()[0].enabled = false;
    app.finish(Ok(()));
    assert!(app.cx.update(|_, cx| themes::entries(cx).is_empty()));
    app.click("manage-theme-nord");
    app.keys("down enter");
    app.api.installed.borrow_mut()[0].enabled = true;
    app.finish(Ok(()));
    app.click("manage-theme-nord");
    app.keys("down down enter");
    app.api.installed.borrow_mut().clear();
    app.finish(Ok(()));
    assert_eq!(app.api.take_calls(), ["enable theme-nord false", "enable theme-nord true", "uninstall theme-nord"]);
    assert!(!app.shown("installed-theme-nord") && app.shown("install-theme-nord"));
    assert_eq!(app.changed.borrow().len(), 6, "once at the start and after each change");
}

#[gpui::test]
fn a_server_is_downloaded_after_asking_once(cx: &mut TestAppContext) {
    let mut app = open("ext-server", true, Vec::new(), cx);
    app.with_list();
    app.install_rust(ServerSource::Missing, None);
    assert!(app.dialog() && app.api.take_calls().is_empty() && app.busy("lang-rust").is_none());
    app.agree();
    assert_eq!(app.api.take_calls(), ["install server lang-rust/rust-analyzer"]);
    assert_eq!(app.busy("lang-rust"), Some(Busy::Download));
    *app.api.servers.borrow_mut() = vec![server(own("1.2.3", false))];
    let before = app.changed.borrow().len();
    app.finish(Ok(()));
    assert!(app.busy("lang-rust").is_none() && !app.shown("problem-lang-rust"));
    assert_eq!(app.changed.borrow()[before..], [1]);

    // An update brings the new server without asking again.
    let mut listed = registry();
    listed.extensions.iter_mut().find(|entry| entry.id == "lang-rust").unwrap().version = "1.1.0".into();
    app.click("extensions-refresh");
    app.answer_list(Ok(listed));
    app.api.take_calls();
    app.click("update-lang-rust");
    *app.api.servers.borrow_mut() = vec![server(own("1.2.3", true))];
    app.finish(Ok(()));
    assert!(!app.dialog());
    assert_eq!(app.api.take_calls(), ["install lang-rust", "install server lang-rust/rust-analyzer"]);
    *app.api.servers.borrow_mut() = vec![server(own("1.3.0", false))];
    app.finish(Ok(()));

    // The gear removes the server, and then offers to install it.
    app.click("manage-lang-rust");
    app.keys("down down enter");
    assert_eq!(app.api.take_calls(), ["uninstall server lang-rust/rust-analyzer"]);
    *app.api.servers.borrow_mut() = vec![server(ServerSource::Missing)];
    app.finish(Ok(()));
    app.click("manage-lang-rust");
    app.keys("down down enter");
    assert!(!app.dialog());
    assert_eq!(app.api.take_calls(), ["install server lang-rust/rust-analyzer"]);
}

#[gpui::test]
fn without_consent_only_the_extension_is_installed(cx: &mut TestAppContext) {
    let mut app = open("ext-cancel", true, Vec::new(), cx);
    app.with_list();
    app.install_rust(ServerSource::Missing, None);
    app.keys("escape");
    assert!(!app.dialog() && app.shown("installed-lang-rust") && app.api.take_calls().is_empty());
    app.click("manage-lang-rust");
    app.keys("down down enter");
    assert!(app.dialog(), "asked again");
}

#[gpui::test]
fn a_server_on_the_path_is_used_as_it_is(cx: &mut TestAppContext) {
    let mut app = open("ext-path", true, Vec::new(), cx);
    app.with_list();
    app.install_rust(ServerSource::System { path: "/usr/local/bin/rust-analyzer".into() }, None);
    assert!(!app.dialog() && app.api.take_calls().is_empty() && app.busy("lang-rust").is_none());
    assert!(app.shown("installed-lang-rust") && !app.shown("problem-lang-rust"));
}

#[gpui::test]
fn what_blocks_a_server_is_said_and_can_be_checked_again(cx: &mut TestAppContext) {
    let mut app = open("ext-blocked", true, Vec::new(), cx);
    app.with_list();
    app.install_rust(ServerSource::Missing, Some("Node.js가 필요해요."));
    assert!(!app.dialog() && app.api.take_calls().is_empty());
    assert!(app.shown("problem-lang-rust") && app.shown("recheck-lang-rust"));
    *app.api.servers.borrow_mut() = vec![server(ServerSource::Missing)];
    app.click("recheck-lang-rust");
    assert!(!app.shown("problem-lang-rust"));
}

#[gpui::test]
fn a_failed_download_keeps_the_extension_and_can_be_retried(cx: &mut TestAppContext) {
    let mut app = open("ext-failed", true, Vec::new(), cx);
    app.with_list();
    app.install_rust(ServerSource::Missing, None);
    app.agree();
    app.api.take_calls();
    app.finish(Err("내려받기가 끊겼어요".into()));
    assert!(app.shown("installed-lang-rust") && app.shown("problem-lang-rust"));
    app.click("retry-lang-rust");
    assert!(!app.dialog() && !app.shown("problem-lang-rust"));
    assert_eq!(app.api.take_calls(), ["install server lang-rust/rust-analyzer"]);
}

#[gpui::test]
fn deleting_an_extension_removes_the_server_baton_installed_first(cx: &mut TestAppContext) {
    let mut app = open("ext-uninstall", true, vec![rust()], cx);
    *app.api.servers.borrow_mut() = vec![server(own("1.2.3", false))];
    app.with_list();
    app.click("extensions-refresh");
    app.answer_list(Ok(registry()));
    app.api.take_calls();
    app.click("manage-lang-rust");
    // Turn off, delete the server, delete.
    app.keys("down down down enter");
    assert_eq!(app.api.take_calls(), ["uninstall server lang-rust/rust-analyzer"]);
    app.finish(Ok(()));
    assert_eq!(app.api.take_calls(), ["uninstall lang-rust"]);
    app.api.installed.borrow_mut().clear();
    app.api.servers.borrow_mut().clear();
    app.finish(Ok(()));
    assert!(!app.shown("installed-lang-rust"));
}

#[gpui::test]
fn a_row_opens_a_page_that_is_a_tab_of_its_own_and_is_not_saved(cx: &mut TestAppContext) {
    let mut app = open("ext-page", true, vec![extension("theme-nord")], cx);
    app.with_list();
    app.click("installed-theme-nord");
    assert_eq!(app.front(), Some(Doc::extension("theme-nord")));
    assert!(app.shown("extension-theme-nord") && app.shown("page-theme-nord"));
    assert!(app.shown("page-choose-theme") && app.shown("page-homepage") && app.shown("page-delete-theme-nord"));

    // Another page takes the same pane.
    app.click("browse-lang-rust");
    assert!(app.shown("page-lang-rust") && app.shown("page-install-lang-rust"));
    app.click("page-install-lang-rust");
    *app.api.installed.borrow_mut() = vec![extension("theme-nord"), rust()];
    *app.api.servers.borrow_mut() = vec![server(ServerSource::Missing)];
    app.finish(Ok(()));
    app.keys("escape");
    assert!(app.shown("server-rust-analyzer") && app.shown("server-install-rust-analyzer"));
    app.click("server-install-rust-analyzer");
    assert!(app.dialog());
    app.agree();
    app.finish(Err("x".into()));
    assert!(app.shown("page-problem-lang-rust") && app.shown("page-retry-lang-rust"));

    // Beside the conversation.
    assert!(app.frame.update(app.cx, |frame, cx| frame.split_active(Zone::Right, cx)));
    app.cx.run_until_parked();
    let page = app.cx.debug_bounds("page-lang-rust").expect("drawn in the new pane");
    assert!(app.frame.read_with(app.cx, |frame, _| frame.layout().is_some_and(|layout| !layout.is_single())));
    assert!(page.left() > px(500.));
    // Files changing doesn't make a diff of it.
    app.frame.update(app.cx, |frame, cx| frame.disk_changed(cx));
    app.cx.run_until_parked();
    assert!(app.shown("page-lang-rust"));

    let saved = app.frame.read_with(app.cx, |frame, _| frame.saved().to_string());
    assert!(!saved.contains("theme-nord") && !saved.contains("lang-rust"), "{saved}");
    app.keys("secondary-w");
    assert!(!app.shown("page-lang-rust"));
}

#[gpui::test]
fn without_a_folder_the_view_is_there_but_no_page(cx: &mut TestAppContext) {
    let mut app = open("ext-nofolder", false, Vec::new(), cx);
    assert!(app.shown("side-extensions") && !app.shown("side-files"));
    app.click("side-extensions");
    app.answer_list(Ok(registry()));
    assert!(app.shown("side-bar") && app.shown("browse-theme-nord"));
    app.click("browse-theme-nord");
    assert_eq!(app.front(), None);
    app.click("side-extensions");
    assert!(!app.shown("side-bar"));
    app.keys("secondary-shift-x");
    assert!(app.shown("side-bar"));
}

#[gpui::test]
fn the_settings_tab_keeps_the_address_and_leads_to_the_view(cx: &mut TestAppContext) {
    let mut app = open("ext-settings", true, vec![extension("theme-nord")], cx);
    app.cx.dispatch_action(OpenSettings);
    app.cx.run_until_parked();
    app.click("settings-tab-extensions");
    assert_eq!(app.api.take_calls(), [format!("registry {DEFAULT_REGISTRY}")]);
    assert!(app.shown("list-loading") && !app.shown("installed-theme-nord"));
    app.answer_list(Ok(registry()));
    assert!(app.shown("list-loaded") && !app.shown("browse-theme-dracula"));

    app.click("extensions-apply");
    app.answer_list(Err("연결할 수 없어요.".into()));
    assert!(app.shown("load-error"));
    app.click("extensions-open");
    assert!(!app.dialog());
    assert_eq!(app.frame.read_with(app.cx, |frame, _| frame.side.clone()), Some(SideView::Extensions));
    assert!(app.shown("installed-theme-nord"));
}

#[gpui::test]
fn another_registry_is_remembered_and_used(cx: &mut TestAppContext) {
    let mut app = open("ext-registry", true, Vec::new(), cx);
    app.show_view();
    let store = app.frame.read_with(app.cx, |frame, _| frame.extensions.clone());
    store.update(app.cx, |store, cx| store.set_registry(" /tmp/index.json ", cx));
    app.cx.run_until_parked();
    assert_eq!(app.api.take_calls().last().unwrap(), "registry /tmp/index.json");
    // The answer for the first address comes too late.
    app.api.registries.borrow()[0].give(Ok(registry()));
    app.cx.run_until_parked();
    assert!(app.shown("list-loading"));
    app.answer_list(Ok(Registry { version: 1, extensions: Vec::new() }));
    assert!(app.shown("list-empty"));
    app.cx.update(|_, cx| assert_eq!(Prefs::get(REGISTRY, cx), json!("/tmp/index.json")));
    store.update(app.cx, |store, cx| store.set_registry(DEFAULT_REGISTRY, cx));
    app.cx.update(|_, cx| assert_eq!(Prefs::get(REGISTRY, cx), json!(null)));
}

#[gpui::test]
fn two_extensions_installed_at_once_both_get_on(cx: &mut TestAppContext) {
    let mut app = open("ext-two", true, Vec::new(), cx);
    app.with_list();
    app.click("install-lang-rust");
    app.click("install-theme-nord");
    *app.api.installed.borrow_mut() = vec![rust(), extension("theme-nord")];
    *app.api.servers.borrow_mut() = vec![server(ServerSource::Missing)];
    // Both answers come before either read is over, so the first read is overtaken.
    for reply in app.api.changes.borrow_mut().drain(..) {
        reply.give(Ok(()));
    }
    app.cx.run_until_parked();
    assert!(app.busy("lang-rust").is_none() && app.busy("theme-nord").is_none());
    assert!(app.dialog(), "the server of the first one is still offered");
}

/// The list with one extension with code that requests `permissions`.
fn code_list(version: &str, permissions: serde_json::Value) -> Registry {
    let entry = json!({
        "id": "todo", "name": "할 일", "version": version, "kinds": ["code"], "permissions": permissions, "files": []
    });
    Registry { version: 1, extensions: vec![serde_json::from_value(entry).unwrap()] }
}

fn code_extension(version: &str, requested: serde_json::Value, granted: serde_json::Value) -> InstalledExtension {
    let manifest = json!({
        "id": "todo", "name": "할 일", "version": version,
        "contributes": { "code": { "api": 1, "main": "main.js", "permissions": requested } }
    });
    InstalledExtension {
        manifest: serde_json::from_value(manifest).unwrap(),
        enabled: true,
        installed_at: 1,
        source: DEFAULT_REGISTRY.into(),
        granted: granted.as_object().unwrap().clone(),
        origins: Default::default(),
    }
}

fn open_code<'a>(name: &str, installed: Vec<InstalledExtension>, list: Registry, cx: &'a mut TestAppContext) -> App<'a> {
    let mut app = open(name, true, installed, cx);
    app.show_view();
    app.answer_list(Ok(list));
    app.api.take_calls();
    app
}

#[gpui::test]
fn permissions_are_agreed_to_before_the_install_and_granted_after_it(cx: &mut TestAppContext) {
    let requested = json!({ "files.read": ["**/*.rs"], "git.read": true });
    let mut app = open_code("perm-install", Vec::new(), code_list("1.0.0", requested.clone()), cx);
    // Shown on the page before, without switches.
    app.click("browse-todo");
    assert!(app.shown("page-permission-files.read") && app.shown("page-permission-git.read"));
    assert!(!app.shown("page-allow-git.read") && !app.shown("page-not-allowed"));

    app.click("install-todo");
    assert!(app.dialog() && app.busy("todo").is_none() && app.api.take_calls().is_empty());
    assert!(app.shown("ask-permission-files.read") && app.shown("ask-permission-git.read"));
    app.keys("escape");
    assert!(!app.dialog() && app.api.take_calls().is_empty());
    // The focus starts on "Cancel".
    app.click("page-install-todo");
    crate::dialog_keys::press_enter(app.cx);
    assert!(!app.dialog() && app.api.take_calls().is_empty());

    app.click("install-todo");
    app.agree();
    assert_eq!(app.api.take_calls(), ["install todo"], "granted only once it is there");
    app.finish(Err("끊겼어요".into()));
    assert!(app.api.take_calls().is_empty());
    app.click("retry-todo");
    assert!(app.dialog() && app.api.take_calls().is_empty(), "trying again asks again");
    app.agree();
    // The manifest requests more than the list said.
    let more = json!({ "files.read": ["**/*.rs"], "files.write": ["**"], "git.read": true });
    *app.api.installed.borrow_mut() = vec![code_extension("1.0.0", more, requested.clone())];
    app.finish(Ok(()));
    assert_eq!(app.api.take_calls(), ["install todo".to_owned(), format!("grant todo {requested}")]);
    assert_eq!(app.busy("todo"), Some(Busy::Install));
    app.finish(Ok(()));
    assert!(app.busy("todo").is_none() && !app.dialog());
    assert!(app.shown("permission-problem-todo") && app.shown("page-not-allowed") && app.shown("page-allow-files.write"));
}

#[gpui::test]
fn a_grant_that_cannot_be_saved_is_said_and_unreadable_requests_are_not_installed(cx: &mut TestAppContext) {
    let requested = json!({ "git.read": true });
    let mut app = open_code("perm-failed", Vec::new(), code_list("1.0.0", requested.clone()), cx);
    app.click("install-todo");
    app.agree();
    *app.api.installed.borrow_mut() = vec![code_extension("1.0.0", requested, json!({}))];
    app.finish(Ok(()));
    app.finish(Err("디스크".into()));
    assert!(app.busy("todo").is_none() && app.shown("problem-todo") && app.shown("permission-problem-todo"));
    app.api.take_calls();

    app.api.installed.borrow_mut().clear();
    app.click("extensions-refresh");
    app.answer_list(Ok(code_list("1.0.0", json!({ "git.read": true, "later": true }))));
    app.api.take_calls();
    app.click("install-todo");
    assert!(!app.dialog() && app.shown("problem-todo") && app.api.take_calls().is_empty());

    app.click("extensions-refresh");
    app.answer_list(Ok(code_list("1.0.0", json!({}))));
    app.api.take_calls();
    app.click("install-todo");
    app.finish(Ok(()));
    assert!(!app.dialog());
    assert_eq!(app.api.take_calls(), ["install todo"], "nothing is requested, nothing granted");
}

#[gpui::test]
fn an_update_asks_only_for_what_is_new_and_keeps_the_rest(cx: &mut TestAppContext) {
    // The user has turned the history off.
    let (requested, granted) = (json!({ "git.read": true, "history.read": true }), json!({ "git.read": true }));
    let mut old = code_extension("1.0.0", requested.clone(), granted.clone());
    // From before the list moved.
    old.source = "https://raw.githubusercontent.com/pmrazor/Baton/main/extensions/index.json".into();
    let mut app = open_code("perm-update", vec![old], code_list("1.1.0", requested.clone()), cx);
    app.click("update-todo");
    assert!(!app.dialog());
    app.finish(Ok(()));
    assert_eq!(app.api.take_calls(), ["install todo".to_owned(), format!("grant todo {granted}")]);
    *app.api.installed.borrow_mut() = vec![code_extension("1.1.0", requested, granted)];
    app.finish(Ok(()));
    assert!(!app.shown("update-todo") && app.shown("permission-problem-todo"));

    let more = json!({ "git.read": true, "history.read": true, "files.read": ["docs/**"] });
    app.click("extensions-refresh");
    app.answer_list(Ok(code_list("1.2.0", more)));
    app.api.take_calls();
    app.click("update-todo");
    assert!(app.dialog() && app.api.take_calls().is_empty());
    assert!(app.shown("ask-permission-files.read") && !app.shown("ask-permission-git.read"));
    assert!(!app.shown("ask-permission-history.read"), "turned off isn't new");
    app.agree();
    app.finish(Ok(()));
    let grant = json!({ "files.read": ["docs/**"], "git.read": true });
    assert_eq!(app.api.take_calls(), ["install todo".to_owned(), format!("grant todo {grant}")]);
}

#[gpui::test]
fn an_update_from_another_place_gets_nothing_without_asking(cx: &mut TestAppContext) {
    let requested = json!({ "git.read": true });
    let mut old = code_extension("1.0.0", requested.clone(), requested.clone());
    old.source = "/elsewhere/index.json".into();
    let mut app = open_code("perm-elsewhere", vec![old], code_list("1.1.0", requested), cx);
    app.click("update-todo");
    assert!(app.dialog() && app.shown("ask-permission-git.read") && app.api.take_calls().is_empty());
}

#[gpui::test]
fn permissions_are_switched_on_the_page(cx: &mut TestAppContext) {
    let requested = json!({ "files.read": ["*.rs", "*.md"], "git.read": true });
    let installed = |granted| vec![code_extension("1.0.0", requested.clone(), granted)];
    let part = json!({ "files.read": ["*.rs"] });
    let mut app = open_code("perm-page", installed(part), code_list("1.0.0", requested.clone()), cx);
    app.click("installed-todo");
    assert!(app.shown("page-not-allowed") && app.shown("permission-problem-todo") && !app.shown("dev-todo"));

    // Some of the paths isn't all of them: the switch is off and turns on the rest.
    app.click("page-allow-files.read");
    let files = json!({ "files.read": ["*.rs", "*.md"] });
    assert_eq!(app.api.take_calls(), [format!("grant todo {files}")]);
    app.click("page-allow-git.read");
    assert!(app.api.take_calls().is_empty(), "one at a time");
    *app.api.installed.borrow_mut() = installed(files);
    app.finish(Ok(()));

    app.click("page-allow-all");
    assert_eq!(app.api.take_calls(), [format!("grant todo {requested}")]);
    *app.api.installed.borrow_mut() = installed(requested.clone());
    app.finish(Ok(()));
    assert!(!app.shown("page-not-allowed") && !app.shown("permission-problem-todo"));

    app.click("page-allow-files.read");
    assert_eq!(app.api.take_calls(), [format!("grant todo {}", json!({ "git.read": true }))]);
    app.finish(Err("디스크".into()));
    assert!(app.shown("page-problem-todo") && !app.shown("page-not-allowed"), "it is as it was");
}

fn is_open_with(app: &mut App, id: u64) -> bool {
    app.frame.read_with(app.cx, |frame, cx| frame.ext_host.read(cx).is_asking(id))
}

/// The extension `todo`, running, in the whole window.
fn open_running<'a>(name: &str, requested: serde_json::Value, cx: &'a mut TestAppContext) -> (App<'a>, Rc<FakeExtApi>) {
    let one = code_extension("1.0.0", requested.clone(), requested.clone());
    let app = open_code(name, vec![one], code_list("1.0.0", requested), cx);
    let api = Rc::new(FakeExtApi::default());
    let host = app.frame.read_with(app.cx, |frame, _| frame.ext_host.clone());
    host.update(app.cx, |host, cx| {
        host.connect_fake(api.clone(), Work::inline());
        host.restart("todo", cx);
        host.on_event(ExtEvent::Started { ext: "todo".into() }, cx);
    });
    app.cx.run_until_parked();
    (app, api)
}

impl App<'_> {
    fn host_event(&mut self, event: ExtEvent) {
        let host = self.frame.read_with(self.cx, |frame, _| frame.ext_host.clone());
        host.update(self.cx, |host, cx| host.on_event(event, cx));
        self.settle();
    }

    fn ask(&mut self, id: u64, ask: Ask) {
        self.host_event(ExtEvent::Ask { id, ext: "todo".into(), ask });
    }

    /// Dialogs come and go with a transition.
    fn settle(&mut self) {
        self.cx.run_until_parked();
        self.cx.executor().advance_clock(std::time::Duration::from_millis(500));
        self.cx.update(|window, _| window.refresh());
        self.cx.run_until_parked();
    }
}

fn ask_origin(private: bool) -> Ask {
    Ask::Origin { origin: "https://api.github.com".into(), private }
}

#[gpui::test]
fn an_address_is_only_allowed_by_its_buttons(cx: &mut TestAppContext) {
    let (mut app, api) = open_running("ask-origin", json!({ "http": ["ask"] }), cx);
    app.ask(1, ask_origin(true));
    assert!(app.dialog() && app.shown("origin-address") && app.shown("origin-private"));
    // By accident: the focus is on "Deny".
    crate::dialog_keys::press_enter(app.cx);
    app.settle();
    assert!(!app.dialog());
    app.ask(2, ask_origin(false));
    assert!(!app.shown("origin-private"));
    app.keys("escape");
    app.settle();
    app.ask(3, ask_origin(false));
    app.click("origin-deny");
    app.settle();
    app.ask(4, ask_origin(false));
    // One that comes meanwhile is shown after it.
    app.ask(5, ask_origin(false));
    app.click("origin-once");
    app.settle();
    assert!(app.dialog() && is_open_with(&mut app, 5));
    app.keys("tab tab");
    crate::dialog_keys::press_enter(app.cx);
    app.settle();
    assert!(!app.dialog());
    // Enter when nothing in the dialog has the focus.
    app.ask(6, ask_origin(false));
    app.cx.dispatch_action(gpui_component::dialog::Confirm { secondary: false });
    app.settle();
    let answers = api.answers();
    let words: Vec<_> = answers.iter().map(|(id, answer)| (*id, answer.as_str())).collect();
    assert_eq!(words, [(1, "Deny"), (2, "Deny"), (3, "Deny"), (4, "Once"), (5, "Always"), (6, "Deny")]);
    assert!(!app.dialog());
}

#[gpui::test]
fn a_long_address_is_shown_in_full_and_the_buttons_stay_there(cx: &mut TestAppContext) {
    let (mut app, _) = open_running("ask-long", json!({ "http": ["ask"] }), cx);
    app.cx.simulate_resize(size(px(800.), px(600.)));
    app.ask(1, Ask::Origin { origin: "https://a.b".into(), private: true });
    let short = app.cx.debug_bounds("origin-address").unwrap();
    app.keys("escape");
    app.settle();
    app.ask(2, Ask::Origin { origin: format!("https://{}.example.com", "a".repeat(200)), private: true });
    let long = app.cx.debug_bounds("origin-address").unwrap();
    assert!(long.size.height > short.size.height * 2. && long.size.width == short.size.width, "it wraps");
    app.keys("escape");
    app.settle();
    app.ask(3, Ask::Origin { origin: format!("https://{}.example.com", "a".repeat(20_000)), private: true });
    assert!(app.cx.debug_bounds("origin-deny").unwrap().bottom() < px(600.));
}

#[gpui::test]
fn a_password_goes_only_into_the_answer(cx: &mut TestAppContext) {
    let (mut app, api) = open_running("ask-secret", json!({ "secrets": true }), cx);
    let secret = || Ask::Secret { name: "token".into(), title: "GitHub 토큰".into(), origin: Some("https://api.github.com".into()) };
    app.ask(1, secret());
    assert!(app.dialog() && app.shown("secret-question"));
    // Nothing typed, nothing saved.
    app.keys("enter");
    app.click("secret-save");
    assert!(app.dialog() && api.answers().is_empty());
    app.cx.simulate_input("hunter2");
    app.keys("enter");
    app.settle();
    assert!(!app.dialog());
    app.ask(2, secret());
    app.cx.simulate_input("pass word");
    app.settle();
    app.click("secret-save");
    app.settle();
    app.ask(3, secret());
    app.cx.simulate_input("typed");
    app.keys("escape");
    app.settle();
    app.ask(4, secret());
    app.cx.simulate_input("typed");
    app.click("secret-cancel");
    app.settle();
    assert!(!app.dialog());
    // The extension stops while it is open.
    app.ask(5, secret());
    app.cx.simulate_input("typed");
    app.host_event(ExtEvent::Stopped { ext: "todo".into(), error: "boom".into() });
    assert!(!app.dialog());
    let answers = api.answers();
    let words: Vec<_> = answers.iter().map(|(id, answer)| (*id, answer.as_str())).collect();
    assert_eq!(words, [(1, "Secret hunter2"), (2, "Secret pass word"), (3, "Deny"), (4, "Deny"), (5, "Deny")]);
}

#[gpui::test]
fn a_question_that_is_dropped_at_once_never_opens(cx: &mut TestAppContext) {
    let (mut app, api) = open_running("ask-dropped", json!({ "http": ["ask"] }), cx);
    let host = app.frame.read_with(app.cx, |frame, _| frame.ext_host.clone());
    host.update(app.cx, |host, cx| {
        host.on_event(ExtEvent::Ask { id: 1, ext: "todo".into(), ask: ask_origin(false) }, cx);
        host.on_event(ExtEvent::Stopped { ext: "todo".into(), error: "boom".into() }, cx);
    });
    app.settle();
    assert!(!app.dialog());
    assert_eq!(api.answers(), [(1, "Deny".to_owned())]);
}

#[gpui::test]
fn allowed_addresses_are_listed_and_forgetting_one_restarts(cx: &mut TestAppContext) {
    let requested = json!({ "http": ["ask"] });
    let (mut app, api) = open_running("origins", requested.clone(), cx);
    app.click("installed-todo");
    assert!(app.shown("page-permission-http") && app.shown("page-asks-http") && !app.shown("page-origins"));
    assert!(!app.shown("page-leaks"));

    app.ask(1, ask_origin(false));
    app.click("origin-always");
    // The backend takes a moment to save it.
    app.settle();
    assert!(!app.shown("page-origins"));
    let mut allowed = code_extension("1.0.0", requested.clone(), requested);
    allowed.origins = [("https://api.github.com".to_owned(), false)].into();
    let forgotten = InstalledExtension { origins: Default::default(), ..allowed.clone() };
    *app.api.installed.borrow_mut() = vec![allowed];
    app.cx.executor().advance_clock(std::time::Duration::from_secs(2));
    app.settle();
    assert!(app.shown("page-origins") && app.shown("page-origin-https://api.github.com"));
    assert_eq!((api.starts(), api.stops()), (1, 0), "it goes on");

    app.api.take_calls();
    app.click("page-forget-https://api.github.com");
    assert_eq!(app.api.take_calls(), ["forget todo https://api.github.com"]);
    app.finish(Err("디스크".into()));
    assert!(app.shown("page-origins") && app.shown("page-problem-todo") && api.stops() == 0);
    app.click("page-forget-https://api.github.com");
    *app.api.installed.borrow_mut() = vec![forgotten];
    app.finish(Ok(()));
    assert!(!app.shown("page-origins"));
    assert_eq!((api.starts(), api.stops()), (2, 1));
}

#[gpui::test]
fn reading_files_and_sending_requests_together_is_warned_about(cx: &mut TestAppContext) {
    let requested = json!({ "git.read": true, "http": ["https://api.github.com"] });
    let mut app = open_code("leaks", Vec::new(), code_list("1.0.0", requested.clone()), cx);
    app.click("browse-todo");
    assert!(app.shown("page-leaks") && !app.shown("page-asks-http"));
    app.click("install-todo");
    assert!(app.shown("ask-leaks"));
    app.keys("escape");

    // An update that only adds the other half.
    let git = json!({ "git.read": true });
    *app.api.installed.borrow_mut() = vec![code_extension("0.9.0", git.clone(), git)];
    app.click("extensions-refresh");
    app.answer_list(Ok(code_list("1.0.0", requested)));
    app.click("update-todo");
    assert!(app.shown("ask-permission-http") && !app.shown("ask-permission-git.read") && app.shown("ask-leaks"));
}

fn open_url(app: &mut App, id: u64, url: &str) {
    let params = json!({ "url": url });
    app.host_event(ExtEvent::Request { id, ext: "todo".into(), method: "ui.openUrl".into(), params });
}

#[gpui::test]
fn what_it_paints_is_on_the_page(cx: &mut TestAppContext) {
    let mut one = code_extension("1.0.0", json!({}), json!({}));
    one.manifest.contributes.insert("decorations".into(), json!([{ "id": "rainbow", "title": "Indent rainbow" }]));
    let mut app = open_code("page-decorations", vec![one], code_list("1.0.0", json!({})), cx);
    app.click("installed-todo");
    assert!(app.shown("page-decoration-rainbow"));
}

#[gpui::test]
fn open_servers_are_on_the_page(cx: &mut TestAppContext) {
    let (mut app, _) = open_running("servers", json!({ "server": true }), cx);
    app.click("installed-todo");
    assert!(app.shown("page-ext-state") && !app.shown("page-server-3000"));
    app.host_event(ExtEvent::Servers { ext: "todo".into(), ports: vec![3000, 8080] });
    assert!(app.shown("page-server-3000") && app.shown("page-server-8080"));
    app.click("page-open-server-8080");
    assert_eq!(app.cx.opened_url().as_deref(), Some("http://127.0.0.1:8080"));
    app.host_event(ExtEvent::Servers { ext: "todo".into(), ports: vec![8080] });
    assert!(!app.shown("page-server-3000") && app.shown("page-server-8080"));
    app.host_event(ExtEvent::Stopped { ext: "todo".into(), error: "boom".into() });
    assert!(!app.shown("page-server-8080"));
}

#[gpui::test]
fn an_address_is_only_opened_by_its_button(cx: &mut TestAppContext) {
    let (mut app, api) = open_running("open-url", json!({}), cx);
    open_url(&mut app, 1, "https://a.b/");
    assert!(app.dialog() && app.shown("open-url-address") && !app.shown("open-url-long"));
    // By accident: the focus is on "Cancel".
    crate::dialog_keys::press_enter(app.cx);
    app.settle();
    open_url(&mut app, 2, "https://a.b/");
    app.keys("escape");
    app.settle();
    open_url(&mut app, 3, "https://a.b/");
    app.click("open-url-cancel");
    app.settle();
    // Enter when nothing in the dialog has the focus.
    open_url(&mut app, 4, "https://a.b/");
    app.cx.dispatch_action(gpui_component::dialog::Confirm { secondary: false });
    app.settle();
    assert!(!app.dialog() && app.cx.opened_url().is_none());

    app.cx.simulate_resize(size(px(800.), px(600.)));
    let long = format!("https://a.b/?q={}", "a".repeat(1_900));
    open_url(&mut app, 5, &long);
    assert!(app.shown("open-url-long"));
    assert!(app.cx.debug_bounds("open-url-open").unwrap().bottom() < px(600.));
    app.click("open-url-open");
    app.settle();
    assert!(!app.dialog());
    assert_eq!(app.cx.opened_url(), Some(long));
    let replies: Vec<_> = (1..=5).map(|id| api.reply_for(id)).collect();
    let no = Some(Ok(json!(false)));
    assert_eq!(replies, [no.clone(), no.clone(), no.clone(), no, Some(Ok(json!(true)))]);
}

#[gpui::test]
fn ext_save_file_dialog_flows(cx: &mut TestAppContext) {
    let (mut app, api) = open_running("ask-save-file", json!({}), cx);
    let picked = std::env::temp_dir().join("exported.csv");

    // 1. Cancel via button and via Escape.
    app.ask(1, Ask::SaveFile { name: "report.csv".into() });
    assert!(app.dialog() && app.shown("save-file-question") && app.shown("save-file-name"));
    app.click("save-file-cancel");
    app.settle();
    assert!(!app.dialog());

    app.ask(2, Ask::SaveFile { name: "report.csv".into() });
    assert!(app.dialog());
    app.keys("escape");
    app.settle();
    assert!(!app.dialog());

    // 2. Choose location -> Baton's small dialog closes, question stays active while system dialog is open,
    // so a queued second question does NOT open on top until the system dialog finishes.
    app.ask(3, Ask::SaveFile { name: "report.csv".into() });
    app.ask(4, Ask::SaveFile { name: "second.csv".into() });
    app.click("save-file-choose");
    app.settle();
    assert!(!app.dialog(), "small dialog closed while system picker is open");
    assert!(is_open_with(&mut app, 3), "question 3 must stay current until system dialog finishes");
    assert!(api.answers().len() == 2, "not answered before system picker resolves");

    let p = picked.clone();
    app.cx.simulate_new_path_selection(move |_| Some(p.clone()));
    app.settle();
    // Now question 4 opens!
    assert!(app.dialog() && is_open_with(&mut app, 4));

    // 3. Cancel in the system save dialog -> Answer::Deny.
    app.click("save-file-choose");
    app.settle();
    assert!(is_open_with(&mut app, 4));
    app.cx.simulate_new_path_selection(|_| None);
    app.settle();
    assert!(!app.dialog());

    // 4. Extension stops while Baton's small dialog is open -> closes & denies once.
    app.ask(5, Ask::SaveFile { name: "stop1.csv".into() });
    assert!(app.dialog());
    app.host_event(ExtEvent::Stopped { ext: "todo".into(), error: "boom".into() });
    assert!(!app.dialog());

    // 5. Extension stops while the system save dialog is open -> denies once; late system selection is ignored.
    let host = app.frame.read_with(app.cx, |frame, _| frame.ext_host.clone());
    host.update(app.cx, |host, cx| {
        host.restart("todo", cx);
        host.on_event(ExtEvent::Started { ext: "todo".into() }, cx);
    });
    app.settle();
    app.ask(6, Ask::SaveFile { name: "stop2.csv".into() });
    app.click("save-file-choose");
    app.settle();
    assert!(is_open_with(&mut app, 6));
    app.host_event(ExtEvent::Stopped { ext: "todo".into(), error: "boom".into() });
    assert!(!is_open_with(&mut app, 6));
    let p = picked.clone();
    app.cx.simulate_new_path_selection(move |_| Some(p.clone()));
    app.settle();

    assert_eq!(
        api.answers(),
        [
            (1, "Deny".to_owned()),
            (2, "Deny".to_owned()),
            (3, format!("Path {}", picked.display())),
            (4, "Deny".to_owned()),
            (5, "Deny".to_owned()),
            (6, "Deny".to_owned()),
        ]
    );
}

#[gpui::test]
fn ext_open_file_dialog_flows(cx: &mut TestAppContext) {
    let (mut app, api) = open_running("ask-open-file", json!({}), cx);
    let existing = std::env::temp_dir().join("data.sqlite");
    let created = std::env::temp_dir().join("fresh.sqlite");

    // 1. Read-only, no create: "New file…" button is absent; choose existing file works.
    app.ask(1, Ask::OpenFile { write: false, create: false });
    assert!(app.dialog() && app.shown("open-file-question") && app.shown("open-file-choose") && !app.shown("open-file-new"));
    app.click("open-file-choose");
    app.settle();
    assert!(!app.dialog() && is_open_with(&mut app, 1));
    let p = existing.clone();
    app.cx.simulate_path_prompt_response(move |_| Some(vec![p.clone()]));
    app.settle();

    // 2. Cancel in existing-file system picker -> Deny.
    app.ask(2, Ask::OpenFile { write: true, create: false });
    assert!(app.dialog() && !app.shown("open-file-new"));
    app.click("open-file-choose");
    app.settle();
    app.cx.simulate_path_prompt_response(|_| None);
    app.settle();

    // 3. With create: true, "New file…" button is shown and opens prompt_for_new_path.
    app.ask(3, Ask::OpenFile { write: true, create: true });
    assert!(app.dialog() && app.shown("open-file-new") && app.shown("open-file-choose"));
    app.click("open-file-new");
    app.settle();
    assert!(!app.dialog() && is_open_with(&mut app, 3));
    let p = created.clone();
    app.cx.simulate_new_path_selection(move |_| Some(p.clone()));
    app.settle();

    // 4. Cancel in Baton's dialog and Escape.
    app.ask(4, Ask::OpenFile { write: false, create: true });
    app.click("open-file-cancel");
    app.settle();
    app.ask(5, Ask::OpenFile { write: false, create: true });
    app.keys("escape");
    app.settle();

    // 5. Stop while system picker is open -> denies once; late pick ignored.
    app.ask(6, Ask::OpenFile { write: true, create: true });
    app.click("open-file-choose");
    app.settle();
    assert!(is_open_with(&mut app, 6));
    app.host_event(ExtEvent::Stopped { ext: "todo".into(), error: "boom".into() });
    let p = existing.clone();
    app.cx.simulate_path_prompt_response(move |_| Some(vec![p.clone()]));
    app.settle();

    assert_eq!(
        api.answers(),
        [
            (1, format!("Path {}", existing.display())),
            (2, "Deny".to_owned()),
            (3, format!("Path {}", created.display())),
            (4, "Deny".to_owned()),
            (5, "Deny".to_owned()),
            (6, "Deny".to_owned()),
        ]
    );
}

#[gpui::test]
fn ext_pem_file_dialog_flows(cx: &mut TestAppContext) {
    let (mut app, api) = open_running("ask-pem-file", json!({}), cx);
    let cert = std::env::temp_dir().join("client.pem");

    // 1. PemFile never shows "New file…" and opens the existing-file picker.
    app.ask(1, Ask::PemFile);
    assert!(app.dialog() && app.shown("open-file-question") && app.shown("open-file-choose") && !app.shown("open-file-new"));
    app.click("open-file-choose");
    app.settle();
    assert!(!app.dialog() && is_open_with(&mut app, 1));
    let p = cert.clone();
    app.cx.simulate_path_prompt_response(move |_| Some(vec![p.clone()]));
    app.settle();

    // 2. Cancel in Baton's dialog -> Deny.
    app.ask(2, Ask::PemFile);
    app.click("open-file-cancel");
    app.settle();

    assert_eq!(api.answers(), [(1, format!("Path {}", cert.display())), (2, "Deny".to_owned())]);
}
