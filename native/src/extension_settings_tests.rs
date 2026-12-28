//! The settings on an extension's page against a pretend backend, in the whole window.

use std::{prelude::v1::test, rc::Rc};

use baton_bridge::{ExtEvent, Work};
use baton_core::extensions::InstalledExtension;
use gpui::{TestAppContext, VisualTestContext, size};
use gpui_component::{Root, WindowExt as _};
use serde_json::{Map, json};

use super::*;
use crate::{
    ext_host::{ExtHostEvent, PageKey, SETTING_GAP, tests::FakeExtApi},
    extensions_panel::tests::{App, open},
};

fn extension(settings: Value) -> InstalledExtension {
    let permissions = json!({ "editor.active": true, "files.read": ["**"] });
    let manifest = json!({
        "id": "todo", "name": "TODO", "version": "1.0.0",
        "contributes": {
            "code": { "api": 1, "main": "main.js", "permissions": permissions },
            "views": [{ "id": "side", "title": "Side", "place": "side" }],
            "decorations": [{ "id": "rainbow", "title": "Rainbow" }],
            "settings": settings
        }
    });
    InstalledExtension {
        manifest: serde_json::from_value(manifest).unwrap(),
        enabled: true,
        installed_at: 1,
        source: String::new(),
        granted: permissions.as_object().unwrap().clone(),
        origins: Default::default(),
    }
}

fn all() -> Value {
    json!([
        { "id": "on", "title": "On", "type": "boolean", "default": true },
        { "id": "size", "title": "Size", "description": "In percent.", "type": "number", "default": 4, "min": 1, "max": 8 },
        { "id": "name", "title": "Name", "type": "string", "placeholder": "Yours" },
        { "id": "mode", "title": "Mode", "type": "select", "default": "a", "options": [{ "value": "a", "label": "A" }, { "value": "b", "label": "B" }] },
        { "id": "color", "title": "Color", "type": "color", "default": "#FF0000" },
        { "id": "clear", "title": "Clear color", "type": "color", "default": "#ff000080" }
    ])
}

fn defaults() -> Map<String, Value> {
    let values = json!({ "on": true, "size": 4, "name": "", "mode": "a", "color": "#FF0000", "clear": "#ff000080" });
    values.as_object().unwrap().clone()
}

/// The page of the extension with these settings.
fn open_page<'a>(name: &str, one: InstalledExtension, cx: &'a mut TestAppContext) -> (App<'a>, Rc<FakeExtApi>) {
    let mut app = open(name, true, vec![one], cx);
    let api = Rc::new(FakeExtApi::default());
    *api.values.borrow_mut() = defaults();
    host(&app).update(app.cx, |host, _| host.connect_fake(api.clone(), Work::inline()));
    app.show_view();
    app.click("installed-todo");
    (app, api)
}

fn host(app: &App) -> Entity<ExtHost> {
    app.frame.read_with(app.cx, |frame, _| frame.ext_host.clone())
}

impl App<'_> {
    fn wait(&mut self, time: Duration) {
        self.cx.executor().advance_clock(time);
        self.cx.run_until_parked();
    }

    fn write(&mut self, words: &str) {
        self.keys("secondary-a");
        self.cx.simulate_input(words);
        self.cx.run_until_parked();
    }

    fn told(&mut self, id: &str, value: Value) {
        let mut values = defaults();
        values.insert(id.to_owned(), value);
        self.told_all(values);
    }

    fn told_all(&mut self, values: Map<String, Value>) {
        host(self).update(self.cx, |host, cx| host.on_event(ExtEvent::Settings { ext: "todo".into(), values }, cx));
        self.cx.run_until_parked();
    }

    fn value(&mut self, id: &str) -> Value {
        host(self).read_with(self.cx, |host, _| host.setting("todo", id).cloned().unwrap_or_default())
    }
}

/// What was to be saved since the last time.
fn saves(api: &FakeExtApi) -> Vec<(String, Option<Value>)> {
    api.saves.borrow_mut().drain(..).map(|(id, value, reply)| {
        reply.give(Ok(()));
        (id, value)
    }).collect()
}

fn saved(id: &str, value: Value) -> Vec<(String, Option<Value>)> {
    vec![(id.to_owned(), Some(value))]
}

#[gpui::test]
fn the_section_is_only_there_with_settings_of_an_enabled_extension(cx: &mut TestAppContext) {
    let (mut app, api) = open_page("settings-section", extension(all()), cx);
    assert!(app.shown("page-settings") && app.shown("setting-on") && app.shown("setting-clear"));
    assert_eq!(api.setting_reads.get(), 1);
    let top = |selector, app: &mut App| app.cx.debug_bounds(selector).unwrap().top();
    assert!(top("page-settings", &mut app) < top("page-permissions", &mut app));

    let mut off = extension(all());
    off.enabled = false;
    let (host, none) = (host(&app), extension(json!([])));
    host.update(app.cx, |host, cx| host.sync_installed(&[off], true, cx));
    app.cx.run_until_parked();
    assert!(!app.shown("page-settings"));
    host.update(app.cx, |host, cx| host.sync_installed(&[none], true, cx));
    app.cx.run_until_parked();
    assert!(!app.shown("page-settings"));

    // An update can bring other ones, which are read again.
    host.update(app.cx, |host, cx| host.sync_installed(&[extension(all())], true, cx));
    app.cx.run_until_parked();
    assert_eq!(api.setting_reads.get(), 2);
    let mut next = extension(json!([{ "id": "on", "title": "On", "type": "boolean", "default": true }]));
    next.manifest.version = "1.0.1".into();
    host.update(app.cx, |host, cx| host.sync_installed(&[next], true, cx));
    app.cx.run_until_parked();
    assert_eq!(api.setting_reads.get(), 3);
    assert!(app.shown("setting-on") && !app.shown("setting-size"));
}

#[gpui::test]
fn each_kind_saves_its_value(cx: &mut TestAppContext) {
    let (mut app, api) = open_page("settings-kinds", extension(all()), cx);
    app.click("setting-control-on");
    assert_eq!(saves(&api), saved("on", json!(false)));

    app.click("setting-control-mode");
    app.keys("down down enter");
    assert_eq!(saves(&api), saved("mode", json!("b")));

    app.click("setting-control-size");
    app.write("2.50");
    app.wait(TYPING_PAUSE * 2);
    assert!(saves(&api).is_empty(), "only when it is done");
    app.keys("enter");
    assert_eq!(saves(&api), saved("size", json!(2.5)));

    app.click("setting-control-name");
    app.write("한 줄");
    assert!(saves(&api).is_empty());
    app.wait(TYPING_PAUSE);
    assert_eq!(saves(&api), saved("name", json!("한 줄")));
    // The focus leaves before the pause is over, and nothing is saved twice.
    app.write("ab");
    app.keys("tab");
    assert!(saves(&api).is_empty(), "the one before was only just saved");
    app.wait(TYPING_PAUSE * 2);
    assert_eq!(saves(&api), saved("name", json!("ab")));

    // Beside the swatch, which is at the left.
    let field = app.cx.debug_bounds("setting-control-color").unwrap();
    app.cx.simulate_click(field.right_center() - point(px(20.), px(0.)), Modifiers::default());
    app.write("#00FF0");
    assert!(saves(&api).is_empty() && !app.shown("setting-error-color"));
    app.write("#00FF00");
    assert_eq!(saves(&api), saved("color", json!("#00ff00")));
    app.wait(SETTING_GAP);
    app.write("#00ff0080");
    app.keys("enter");
    assert!(app.shown("setting-error-color") && saves(&api).is_empty(), "the default has no alpha");
}

#[gpui::test]
fn a_wrong_number_is_not_saved(cx: &mut TestAppContext) {
    let (mut app, api) = open_page("settings-wrong", extension(all()), cx);
    app.click("setting-control-size");
    for wrong in ["9", "abc", "NaN", ""] {
        app.keys("secondary-a backspace");
        app.cx.simulate_input(wrong);
        app.keys("enter");
        assert!(app.shown("setting-error-size"), "{wrong}");
    }
    app.keys("escape");
    assert!(!app.shown("setting-error-size"));
    app.keys("enter tab");
    assert!(!app.shown("setting-error-size") && saves(&api).is_empty(), "it is 4 again");

    app.click("setting-control-size");
    app.write("9");
    app.click("setting-control-name");
    assert!(app.shown("setting-error-size") && saves(&api).is_empty());
    app.told("size", json!(5));
    assert!(!app.shown("setting-error-size"), "nobody is typing there");
}

#[gpui::test]
fn reset_goes_back_to_the_default(cx: &mut TestAppContext) {
    let (mut app, api) = open_page("settings-reset", extension(all()), cx);
    assert!(!app.shown("setting-reset-size") && !app.shown("setting-reset-color"));
    app.told("size", json!(7));
    app.click("setting-reset-size");
    assert_eq!(saves(&api), [("size".to_owned(), None)]);
    assert_eq!(app.value("size"), json!(4));
    assert!(!app.shown("setting-reset-size"));
}

#[gpui::test]
fn an_event_changes_the_controls_but_not_what_is_being_typed(cx: &mut TestAppContext) {
    let (mut app, api) = open_page("settings-event", extension(all()), cx);
    app.click("setting-control-name");
    app.write("mine");
    app.told("size", json!(7));
    app.told("name", json!("theirs"));
    app.wait(TYPING_PAUSE);
    assert_eq!(saves(&api), saved("name", json!("mine")));

    // The number that is there now goes on from the script's.
    app.told("size", json!(7));
    app.click("setting-control-size");
    app.keys("end backspace 6 enter");
    assert_eq!(saves(&api), saved("size", json!(6)));

    app.told("on", json!(false));
    app.wait(SETTING_GAP);
    app.click("setting-control-on");
    assert_eq!(saves(&api), saved("on", json!(true)));
}

#[gpui::test]
fn an_event_asks_for_views_and_decorations_again(cx: &mut TestAppContext) {
    let (mut app, api) = open_page("settings-refresh", extension(all()), cx);
    let host = host(&app);
    let events = Rc::new(std::cell::Cell::new(0));
    host.update(app.cx, |host, cx| {
        host.set_visible([PageKey::side("todo", "side")].into(), cx);
        host.on_event(ExtEvent::Started { ext: "todo".into() }, cx);
    });
    app.cx.run_until_parked();
    assert_eq!(api.call_count(), 1);
    api.resolve_call(0, Ok(json!({ "body": { "type": "list", "rows": [] } })));
    app.cx.run_until_parked();
    let count = events.clone();
    app.cx.update(|_, cx| {
        let changed = move |_, event: &ExtHostEvent, _: &mut gpui::App| {
            if *event == ExtHostEvent::DecorationsChanged {
                count.set(count.get() + 1);
            }
        };
        cx.subscribe(&host, changed).detach();
    });
    std::thread::sleep(Duration::from_millis(110));
    let folder = app.folder.path().to_owned();
    let refreshes = |app: &mut App| host.read_with(app.cx, |host, _| host.decorators(&folder)[0].refreshes);
    let before = refreshes(&mut app);
    app.told("size", json!(7));
    assert_eq!((api.call_count(), events.get(), refreshes(&mut app)), (2, 1, before + 1));
}

/// Only the section, so that it can be reached and dropped.
struct Alone(Option<Entity<ExtSettings>>);

impl Render for Alone {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().children(self.0.clone())
    }
}

type Section<'a> = (Entity<Alone>, Entity<ExtHost>, Rc<FakeExtApi>, &'a mut VisualTestContext);

fn open_alone(cx: &mut TestAppContext) -> Section<'_> {
    cx.update(gpui_component::init);
    let api = Rc::new(FakeExtApi::default());
    *api.values.borrow_mut() = defaults();
    let host = cx.new(|_| ExtHost::default());
    host.update(cx, |host, cx| {
        host.connect_fake(api.clone(), Work::inline());
        host.sync_installed(&[extension(all())], true, cx);
    });
    let mut alone = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let section = cx.new(|cx| ExtSettings::new(host.clone(), "todo".into(), window, cx));
        let view = cx.new(|_| Alone(Some(section)));
        alone = Some(view.clone());
        Root::new(view, window, cx)
    });
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    (alone.unwrap(), host, api, cx)
}

#[gpui::test]
fn of_quick_changes_the_last_one_wins(cx: &mut TestAppContext) {
    let (alone, host, api, cx) = open_alone(cx);
    let picker = alone.read_with(cx, |alone, cx| {
        let rows = &alone.0.as_ref().unwrap().read(cx).rows;
        rows.iter().find(|row| row.spec.id == "color").unwrap().picker.as_ref().unwrap().0.clone()
    });
    let wait = |time, cx: &mut VisualTestContext| {
        cx.executor().advance_clock(time);
        cx.run_until_parked();
    };
    let value = |cx: &mut VisualTestContext| host.read_with(cx, |host, _| host.setting("todo", "color").cloned().unwrap());
    for color in [0x00ff00, 0x0000ff, 0x00ffff, 0x123456] {
        picker.update_in(cx, |picker, window, cx| picker.update_color(Hsla { a: 0.5, ..rgb(color).into() }, window, cx));
        cx.run_until_parked();
        assert_eq!(picker.read_with(cx, |picker, _| picker.value().unwrap().a), 1., "the default has no alpha");
    }
    wait(SETTING_GAP * 3, cx);
    assert_eq!(saves(&api), saved("color", json!("#00ff00")), "one at a time");
    let mut values = defaults();
    values.insert("color".into(), json!("#00ff00"));
    host.update(cx, |host, cx| host.on_event(ExtEvent::Settings { ext: "todo".into(), values }, cx));
    assert_eq!(value(cx), json!("#123456"), "the control doesn't jump back");
    wait(SETTING_GAP, cx);
    assert_eq!(saves(&api), saved("color", json!("#123456")));
    wait(SETTING_GAP, cx);
    assert!(saves(&api).is_empty());
    assert_eq!(value(cx), json!("#123456"), "also without the event");
    assert_eq!(picker.read_with(cx, |picker, _| hex(picker.value().unwrap(), false)), "#123456");
}

#[gpui::test]
fn nothing_is_saved_while_composing_and_the_rest_when_it_goes(cx: &mut TestAppContext) {
    let (alone, _host, api, cx) = open_alone(cx);
    let input = alone.read_with(cx, |alone, cx| {
        let rows = &alone.0.as_ref().unwrap().read(cx).rows;
        rows.iter().find(|row| row.spec.id == "name").unwrap().field.as_ref().unwrap().input.clone()
    });
    input.update_in(cx, |input, window, cx| {
        input.focus(window, cx);
        input.replace_text_in_range(None, "a", window, cx);
        input.replace_and_mark_text_in_range(None, "하", None, window, cx);
    });
    cx.run_until_parked();
    cx.executor().advance_clock(TYPING_PAUSE * 2);
    cx.run_until_parked();
    assert!(saves(&api).is_empty());
    input.update_in(cx, |input, window, cx| input.replace_text_in_range(None, "한", window, cx));
    cx.run_until_parked();
    alone.update(cx, |alone, cx| {
        alone.0 = None;
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(saves(&api), saved("name", json!("a한")));
}

#[gpui::test]
fn a_failed_save_goes_back(cx: &mut TestAppContext) {
    let (mut app, api) = open_page("settings-failed", extension(all()), cx);
    app.click("setting-control-size");
    app.write("6");
    app.keys("enter");
    assert_eq!(app.value("size"), json!(6));
    assert!(app.shown("setting-reset-size"));
    api.saves.borrow()[0].2.give(Err("disk".into()));
    app.cx.run_until_parked();
    assert_eq!(app.value("size"), json!(4));
    assert!(!app.shown("setting-reset-size"));
    assert_eq!(app.cx.update(|window, cx| window.notifications(cx).len()), 1);
}

#[gpui::test]
fn typing_is_saved_when_another_page_is_shown(cx: &mut TestAppContext) {
    let (mut app, api) = open_page("settings-close", extension(all()), cx);
    app.click("setting-control-name");
    app.write("mine");
    let code = app.frame.read_with(app.cx, |frame, _| frame.code.clone());
    code.update(app.cx, |code, cx| code.open(crate::code::Doc::file("main.rs"), None, cx));
    app.cx.run_until_parked();
    assert!(!app.shown("page-settings"));
    assert_eq!(saves(&api), saved("name", json!("mine")));

    // The one saved last is there again.
    app.told("name", json!("mine"));
    app.click("installed-todo");
    assert!(app.shown("setting-reset-name"));
}

#[gpui::test]
fn the_keyboard_reaches_every_control_and_narrow_rows_break(cx: &mut TestAppContext) {
    let (_alone, host, api, cx) = open_alone(cx);
    cx.simulate_resize(size(px(700.), px(600.)));
    cx.run_until_parked();
    let keys = |keys: &str, cx: &mut VisualTestContext| {
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
    };
    let bounds = |selector, cx: &mut VisualTestContext| cx.debug_bounds(selector).unwrap();
    let (row, control) = (bounds("setting-size", cx), bounds("setting-control-size", cx));
    assert!((row.right() - control.right()).abs() < px(1.) && control.top() < row.center().y, "{row:?} {control:?}");

    // The switch, the number, the text, the menu, the swatch and its field.
    keys("tab", cx);
    crate::dialog_keys::press_enter(cx);
    assert_eq!(saves(&api), saved("on", json!(false)));
    // There is a reset now, before the switch.
    keys("tab", cx);
    cx.simulate_input("5");
    keys("tab", cx);
    assert!(bounds("setting-error-size", cx).top() >= control.bottom(), "it says 45 or 54");
    cx.simulate_input("x");
    keys("tab tab tab", cx);
    cx.executor().advance_clock(TYPING_PAUSE);
    cx.run_until_parked();
    assert_eq!(saves(&api), saved("name", json!("x")));
    keys("secondary-a", cx);
    cx.simulate_input("#0000ff");
    cx.run_until_parked();
    assert_eq!(saves(&api), saved("color", json!("#0000ff")));

    // Back to the reset of the color: field, swatch, reset. The focus goes on to the swatch.
    cx.executor().advance_clock(SETTING_GAP);
    cx.run_until_parked();
    keys("shift-tab shift-tab", cx);
    crate::dialog_keys::press_enter(cx);
    cx.run_until_parked();
    assert_eq!(saves(&api), [("color".to_owned(), None)]);
    assert_eq!(host.read_with(cx, |host, _| host.setting("todo", "color").cloned()), Some(json!("#FF0000")));
    assert!(cx.update(|window, cx| window.focused(cx).is_some()));

    cx.simulate_resize(size(px(300.), px(900.)));
    cx.run_until_parked();
    let (row, control) = (bounds("setting-name", cx), bounds("setting-control-name", cx));
    assert!(control.top() > row.top() + px(20.) && control.right() <= row.right(), "{row:?} {control:?}");
}
