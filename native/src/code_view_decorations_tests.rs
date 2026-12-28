use std::{prelude::v1::test, rc::Rc};

use baton_bridge::{ExtEvent, Work};
use baton_core::extensions::InstalledExtension;
use baton_ext::decorations::{DecoratedFile, MAX_DECORATIONS};
use serde_json::{Value, json};

use super::*;
use crate::{
    code::tests::TempFolder,
    code_view::tests::{Window, mount},
    ext_host::{
        ExtState, MAX_CRASHES,
        tests::{FakeExtApi, painter},
    },
    theme::Look,
};

struct Painting<'a> {
    w: Window<'a>,
    host: Entity<ExtHost>,
    api: Rc<FakeExtApi>,
}

fn both() -> Value {
    json!({ "editor.active": true, "files.read": ["**"] })
}

fn setup<'a>(folder: &TempFolder, granted: Value, cx: &'a mut TestAppContext) -> Painting<'a> {
    let api = Rc::new(FakeExtApi::default());
    let host = cx.new(|cx| {
        let mut host = ExtHost::default();
        host.connect_fake(api.clone(), Work::inline());
        host.set_folder(Some(folder.path().into()), cx);
        host.sync_installed(&[painter(granted)], true, cx);
        host
    });
    let w = mount(folder, cx);
    w.view.update(w.cx, |view, cx| view.set_ext_host(host.clone(), cx));
    w.cx.run_until_parked();
    Painting { w, host, api }
}

fn paint(line: usize, start: usize, end: usize) -> Value {
    json!({ "line": line, "start": start, "end": end, "color": { "light": "#ff0000", "dark": "#00ff0080" } })
}

impl Painting<'_> {
    fn event(&mut self, event: ExtEvent) {
        self.host.update(self.w.cx, |host, cx| host.on_event(event, cx));
        self.w.cx.run_until_parked();
    }

    fn started(&mut self) {
        self.event(ExtEvent::Started { ext: "painter".into() });
    }

    fn stopped(&mut self) {
        self.event(ExtEvent::Stopped { ext: "painter".into(), error: "x".into() });
    }

    fn installed(&mut self, one: InstalledExtension) {
        self.host.update(self.w.cx, |host, cx| host.sync_installed(&[one], true, cx));
        self.w.cx.run_until_parked();
    }

    fn refresh(&mut self, id: u64, params: Value) {
        self.event(ExtEvent::Request { id, ext: "painter".into(), method: "editor.decorations.refresh".into(), params });
    }

    fn open(&mut self, path: &str) {
        self.w.open(Doc::file(path), None);
    }

    /// The files asked about up to now.
    fn asked(&self) -> Vec<DecoratedFile> {
        self.api.decorated().into_iter().map(|(_, _, file)| file).collect()
    }

    /// Answers the last question.
    fn answer(&mut self, reply: Result<Value, String>) {
        let at = self.api.decorated().last().expect("nothing was asked").0;
        self.api.resolve_call(at, reply);
        self.w.cx.run_until_parked();
    }

    /// What is painted in the file, whether it is on screen or not.
    fn ranges(&mut self, path: &str) -> Vec<(usize, usize)> {
        self.w.view.read_with(self.w.cx, |view, cx| {
            let buffer = view.buffers.iter().find(|buffer| buffer.path == path).unwrap();
            buffer.decorations.layers.iter().flat_map(|layer| layer.marks.get_ranges(cx)).map(|one| (one.start, one.end)).collect()
        })
    }

    fn rest(&mut self) {
        self.w.wait(DECORATE_DELAY);
    }

    fn logs(&mut self) -> Vec<String> {
        self.host.read_with(self.w.cx, |host, _| host.logs("painter").iter().map(|one| one.text.to_string()).collect())
    }
}

#[gpui::test]
fn it_starts_for_a_file_on_screen_and_paints(cx: &mut TestAppContext) {
    let folder = TempFolder::new("deco-lazy", &[("a.rs", "fn a() {\n  b\n}\n"), ("b.txt", "\tx\r\n\ty\r\n")]);
    let mut p = setup(&folder, both(), cx);
    assert_eq!(p.api.starts(), 0, "no file is open");
    p.open("a.rs");
    assert_eq!((p.api.starts(), p.asked().len()), (1, 0), "asked once it runs");
    p.started();
    let file = DecoratedFile {
        path: "a.rs".into(),
        language: Some("rust".into()),
        text: "fn a() {\n  b\n}\n".into(),
        tab_size: 2,
        insert_spaces: true,
    };
    assert_eq!(p.asked(), [file]);
    p.answer(Ok(json!([paint(2, 0, 2)])));
    assert_eq!(p.ranges("a.rs"), [(9, 11)]);
    p.w.view.update(p.w.cx, |view, cx| view.refresh_decorations(cx));
    p.rest();
    assert_eq!(p.asked().len(), 1, "it is known");

    p.open("b.txt");
    let file = p.asked().pop().unwrap();
    assert_eq!((file.language, file.text.as_str(), file.insert_spaces), (None, "\tx\n\ty\n", false));
    // It may not read this one.
    p.answer(Err("no".into()));
    assert!(p.ranges("b.txt").is_empty() && p.logs().is_empty());
}

#[gpui::test]
fn it_needs_both_permissions(cx: &mut TestAppContext) {
    let folder = TempFolder::new("deco-grants", &[("a.rs", "a")]);
    let mut p = setup(&folder, json!({ "editor.active": true }), cx);
    p.open("a.rs");
    p.installed(painter(json!({ "files.read": ["**"] })));
    assert_eq!(p.api.starts(), 0);
    p.installed(painter(both()));
    assert_eq!(p.api.starts(), 1, "the file is on screen");
    p.started();
    p.answer(Ok(json!([paint(1, 0, 1)])));
    assert_eq!(p.ranges("a.rs"), [(0, 1)]);
    p.installed(painter(json!({ "editor.active": true })));
    assert!(p.ranges("a.rs").is_empty());
}

#[gpui::test]
fn several_edits_are_asked_about_once(cx: &mut TestAppContext) {
    let folder = TempFolder::new("deco-edits", &[("a.rs", "ab")]);
    let mut p = setup(&folder, both(), cx);
    p.open("a.rs");
    p.started();
    p.answer(Ok(json!([paint(1, 1, 2)])));
    for letter in ["x", "y", "z"] {
        p.w.cx.simulate_input(letter);
        p.w.wait(DECORATE_DELAY / 2);
    }
    assert_eq!(p.asked().len(), 1);
    assert_eq!(p.ranges("a.rs"), [(4, 5)], "it moved along");
    p.rest();
    assert_eq!(p.asked().len(), 2);
    assert_eq!(p.asked()[1].text, "xyzab");

    // An answer about a text that is no longer there.
    p.w.cx.simulate_input("!");
    p.answer(Ok(json!([paint(1, 0, 5)])));
    assert_eq!(p.ranges("a.rs"), [(5, 6)]);
    p.rest();
    assert_eq!(p.asked()[2].text, "xyz!ab");
    // Only one question at a time, also after another edit.
    p.w.cx.simulate_input("?");
    p.rest();
    assert_eq!(p.asked().len(), 3);
    p.answer(Ok(json!([paint(1, 0, 1)])));
    p.rest();
    assert_eq!(p.asked()[3].text, "xyz!?ab");
    p.answer(Ok(json!([paint(1, 0, 1)])));
    assert_eq!(p.ranges("a.rs"), [(0, 1)]);
}

#[gpui::test]
fn what_an_extension_painted_goes_with_it(cx: &mut TestAppContext) {
    let folder = TempFolder::new("deco-stop", &[("a.rs", "ab"), ("b.rs", "cd")]);
    let mut p = setup(&folder, both(), cx);
    p.open("b.rs");
    p.started();
    p.answer(Ok(json!([paint(1, 0, 1)])));
    p.open("a.rs");
    p.answer(Ok(json!([paint(1, 0, 1)])));
    p.stopped();
    assert!(p.ranges("a.rs").is_empty() && p.ranges("b.rs").is_empty());
    assert_eq!(p.api.starts(), 1, "not by itself");

    // Another file coming on screen gives it another try, as with a view.
    p.open("b.rs");
    assert_eq!(p.api.starts(), 2);
    p.started();
    p.answer(Ok(json!([paint(1, 0, 2)])));
    assert_eq!(p.ranges("b.rs"), [(0, 2)]);
    // What it painted stays until the next run has an answer.
    p.host.update(p.w.cx, |host, cx| host.restart("painter", cx));
    p.w.cx.run_until_parked();
    assert_eq!(p.ranges("b.rs"), [(0, 2)]);
    let before = p.asked().len();
    p.started();
    p.rest();
    assert_eq!(p.asked().len(), before + 1);
    p.answer(Ok(json!([paint(1, 1, 2)])));
    assert_eq!(p.ranges("b.rs"), [(1, 2)]);
    p.installed(InstalledExtension { enabled: false, ..painter(both()) });
    assert!(p.ranges("b.rs").is_empty());

    p.installed(painter(both()));
    for path in ["a.rs", "b.rs", "a.rs"].into_iter().take(MAX_CRASHES) {
        p.stopped();
        p.open(path);
    }
    let starts = p.api.starts();
    p.open("b.rs");
    p.open("a.rs");
    assert_eq!(p.api.starts(), starts, "blocked");
    assert!(p.host.read_with(p.w.cx, |host, _| matches!(host.state("painter"), ExtState::Failed(_))));
}

#[gpui::test]
fn a_refresh_asks_again(cx: &mut TestAppContext) {
    let folder = TempFolder::new("deco-refresh", &[("a.rs", "ab")]);
    let mut p = setup(&folder, both(), cx);
    p.open("a.rs");
    p.started();
    // While it is being asked: the answer is right for the text, and then it is asked again.
    p.refresh(1, json!({ "id": null }));
    assert_eq!(p.asked().len(), 1);
    p.answer(Ok(json!([paint(1, 0, 1)])));
    assert_eq!(p.ranges("a.rs"), [(0, 1)]);
    p.rest();
    assert_eq!(p.asked().len(), 2);
    p.answer(Ok(json!([paint(1, 0, 2)])));
    p.rest();
    assert_eq!(p.asked().len(), 2);

    p.refresh(2, json!({ "id": "rainbow" }));
    assert_eq!(p.asked().len(), 3);
    p.answer(Ok(Value::Null));
    assert!(p.ranges("a.rs").is_empty());
    p.refresh(3, json!({ "id": "other" }));
    p.rest();
    assert_eq!(p.asked().len(), 3);
    assert_eq!((p.api.reply_for(1), p.api.reply_for(2)), (Some(Ok(Value::Null)), Some(Ok(Value::Null))));
    assert!(p.api.reply_for(3).unwrap().is_err());
}

#[gpui::test]
fn hidden_files_wait_until_they_are_shown(cx: &mut TestAppContext) {
    let folder = TempFolder::new("deco-hidden", &[("a.rs", "ab"), ("b.rs", "cd"), ("c.rs", "ef")]);
    let mut p = setup(&folder, both(), cx);
    p.open("a.rs");
    p.started();
    p.answer(Ok(json!([paint(1, 0, 1)])));
    p.open("b.rs");
    p.answer(Ok(json!([])));
    p.refresh(1, json!({ "id": null }));
    p.rest();
    let paths = |p: &Painting| p.asked().into_iter().map(|file| file.path).collect::<Vec<_>>();
    assert_eq!(paths(&p), ["a.rs", "b.rs", "b.rs"]);
    p.answer(Ok(json!([])));
    p.open("a.rs");
    assert_eq!(paths(&p)[3..], ["a.rs"]);
    p.answer(Ok(json!([])));

    // Side by side both are asked about.
    p.open("c.rs");
    p.answer(Ok(json!([])));
    p.refresh(2, json!({ "id": null }));
    p.rest();
    p.answer(Ok(json!([])));
    let docs = ["a.rs", "c.rs"].map(|path| (folder.path().to_owned(), Doc::file(path)));
    p.w.view.update_in(p.w.cx, |view, window, cx| view.set_visible(docs.to_vec(), window, cx));
    p.w.cx.run_until_parked();
    assert_eq!(paths(&p)[4..], ["c.rs", "c.rs", "a.rs"]);

    let host = p.host.clone();
    host.update(p.w.cx, |host, cx| host.set_folder(Some("/elsewhere".into()), cx));
    p.w.cx.run_until_parked();
    assert!(p.w.view.read_with(p.w.cx, |view, _| view.buffers.iter().all(|buffer| buffer.decorations.layers.is_empty())));
}

#[gpui::test]
fn long_files_are_left_alone(cx: &mut TestAppContext) {
    let long = "x".repeat(MAX_TEXT + 1);
    let folder = TempFolder::new("deco-long", &[("a.txt", &long)]);
    let mut p = setup(&folder, both(), cx);
    p.open("a.txt");
    assert_eq!(p.api.starts(), 0);
}

#[gpui::test]
fn mistakes_are_logged_once_in_a_run(cx: &mut TestAppContext) {
    let folder = TempFolder::new("deco-wrong", &[("a.rs", "ab")]);
    let mut p = setup(&folder, both(), cx);
    p.open("a.rs");
    p.started();
    for id in 1..=2 {
        p.answer(Ok(json!("x")));
        p.rest();
        p.refresh(id, json!({ "id": null }));
    }
    assert_eq!(p.logs(), ["rainbow: The decorations must be a list."]);
    for id in 3..=4 {
        p.answer(Ok(json!(vec![paint(1, 0, 1); MAX_DECORATIONS + 1])));
        p.rest();
        p.refresh(id, json!({ "id": null }));
    }
    assert_eq!(p.ranges("a.rs").len(), MAX_DECORATIONS);
    assert_eq!(p.logs()[1..], ["rainbow: Only the first 20000 decorations of a file are shown."]);

    p.host.update(p.w.cx, |host, cx| host.restart("painter", cx));
    p.started();
    p.rest();
    p.answer(Ok(json!("x")));
    assert_eq!(p.logs().len(), 3);
}

#[gpui::test]
fn colors_follow_the_look(cx: &mut TestAppContext) {
    let folder = TempFolder::new("deco-colors", &[("a.rs", "ab")]);
    let mut p = setup(&folder, both(), cx);
    let look = |p: &mut Painting, dark: bool| {
        p.w.cx.update(|_, cx| {
            cx.set_global(Look::built_in(dark));
            Theme::change(if dark { gpui_component::ThemeMode::Dark } else { gpui_component::ThemeMode::Light }, None, cx);
        });
        p.w.cx.run_until_parked();
    };
    let dark = |p: &mut Painting| p.w.view.read_with(p.w.cx, |view, _| view.buffers[0].decorations.layers[0].painted.as_ref().unwrap().dark);
    look(&mut p, false);
    p.open("a.rs");
    p.started();
    p.answer(Ok(json!([paint(1, 0, 1)])));
    assert!(!dark(&mut p));
    look(&mut p, true);
    assert!(dark(&mut p));
    assert_eq!((p.ranges("a.rs"), p.asked().len()), (vec![(0, 1)], 1), "not asked again");

    let found = p.w.view.read_with(p.w.cx, |view, _| view.buffers[0].decorations.layers[0].painted.as_ref().unwrap().found.clone());
    let color = |dark: bool| range_decorations(&found, dark)[0].color();
    assert_eq!((color(false), color(true)), (Some(rgba(0xff0000ff).into()), Some(rgba(0x00ff0080).into())));
}

#[gpui::test]
fn the_marks_of_words_stay_on_top(cx: &mut TestAppContext) {
    let folder = TempFolder::new("deco-order", &[("a.rs", "ab ab (c)")]);
    let mut p = setup(&folder, both(), cx);
    p.open("a.rs");
    p.w.wait(WORDS_DELAY * 2);
    let marks = |p: &mut Painting| {
        p.w.view.read_with(p.w.cx, |view, cx| {
            let marks = view.buffers[0].word_marks.clone().unwrap();
            // The number that decides the order isn't public, but it is in the debug text.
            (format!("{marks:?}"), marks.get_ranges(cx))
        })
    };
    let (id, words) = marks(&mut p);
    assert_eq!(words, [0..2, 3..5]);
    p.started();
    let (raised, words) = marks(&mut p);
    assert!(raised != id);
    assert_eq!(words, [0..2, 3..5]);
    p.w.cx.simulate_keystrokes("right right right right");
    p.w.wait(WORDS_DELAY * 2);
    assert_eq!(marks(&mut p), (raised, words), "made again once only");
}
