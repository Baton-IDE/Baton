//! Code of an extension's page, to read or to edit (`Body::Code`). `ext_complete.rs` offers completions in it.

use std::rc::Rc;

use baton_ext::{
    page::{Body, Code, MAX_CODE, Page},
    protocol::Selection,
};
use gpui::{
    Action, App, AppContext as _, Context, Entity, FocusHandle, Focusable as _, InteractiveElement as _, IntoElement, KeyBinding, ParentElement as _,
    Pixels, Point, Render, SharedString, Styled as _, Subscription, Window, div, prelude::FluentBuilder as _, px, relative,
};
use gpui_component::{
    Sizable as _,
    clipboard::Clipboard,
    highlighter::LanguageRegistry,
    input::{Editor, EditorState, Enter, Escape, IndentInline, InputEvent, Rope, ShowCompletions, TabSize},
    notification::Notification,
};

use crate::{
    code_indent, code_text,
    ext_complete::{self, Completer},
    ext_part::Part,
    theme::tokens,
    toast,
};

/// Longer texts are shown without colours.
const MAX_COLOURED: usize = 512 * 1024;
/// A longer line wraps in any case: without wrapping the library lays out all of it, however little is seen.
const MAX_UNWRAPPED: usize = 5_000;
const EDITOR_CONTEXT: &str = "ExtCode > Input && !SearchPanel";

/// The same keys as in the editor of files.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("ctrl-space", ShowCompletions, Some(EDITOR_CONTEXT))]);
    #[cfg(target_os = "macos")]
    cx.bind_keys([KeyBinding::new("alt-escape", ShowCompletions, Some(EDITOR_CONTEXT))]);
}

pub struct ExtCode {
    part: Part,
    page: Rc<Page>,
    editor: Entity<EditorState>,
    /// The id of the text in `editor`; `None` when it is only to read.
    id: Option<String>,
    wrap: bool,
    /// Where `editor` was scrolled to since it was last drawn; it doesn't tell before.
    scrolled: Option<Point<Pixels>>,
    copy_focus: FocusHandle,
    completer: Option<Rc<Completer>>,
    _subscriptions: [Subscription; 2],
}

impl ExtCode {
    pub fn new(part: Part, page: Rc<Page>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let code = code(&part, &page);
        let (editor, wrap, _subscriptions) = editor(&part, &code, window, cx);
        let copy_focus = cx.focus_handle();
        let mut this = Self { part, page, editor, id: None, wrap, scrolled: None, copy_focus, completer: None, _subscriptions };
        this.set_editor(&code, cx);
        this
    }

    /// There is another editor, which shows `code`.
    fn set_editor(&mut self, code: &Code, cx: &mut Context<Self>) {
        self.id = code.id.clone();
        self.set_completer(code, cx);
        if let Some(id) = &self.id {
            self.part.add_code(id, &self.editor, cx);
        }
    }

    fn set_completer(&mut self, code: &Code, cx: &mut Context<Self>) {
        let wanted = code.id.clone().zip(code.complete.clone());
        self.completer = wanted.map(|(id, complete)| Rc::new(Completer::new(self.part.clone(), id, complete)));
        self.editor.update(cx, |editor, cx| {
            // What the one before found or is still asked.
            editor.dismiss_lsp_overlays(cx);
            let options = editor.lsp_mut();
            options.completion_provider = self.completer.clone().map(|completer| completer as _);
            options.completion_menu.max_width = px(480.);
            options.set_completion_highlighter(Rc::new(ext_complete::highlight));
        });
    }

    /// The page was sent again.
    pub fn set_page(&mut self, page: Rc<Page>, window: &mut Window, cx: &mut Context<Self>) {
        let (old, new) = (code(&self.part, &self.page), code(&self.part, &page));
        // The host kept what was typed; it isn't told text that is still being composed.
        let kept = self.page.version == page.version && old.text == new.text;
        self.page = page;
        cx.notify();
        if new.id != self.id {
            let focused = self.editor.focus_handle(cx).contains_focused(window, cx);
            (self.editor, self.wrap, self._subscriptions) = editor(&self.part, &new, window, cx);
            self.set_editor(&new, cx);
            self.scrolled = None;
            if focused {
                self.focus(window, cx);
            }
            return;
        }
        if new.complete != old.complete {
            self.set_completer(&new, cx);
        }
        let text = shown_text(&self.part, &new, cx);
        let language = language(new.language.as_deref(), &text);
        let (editable, scrolled) = (self.id.is_some(), self.scrolled);
        let wrap = wraps(&new, &text);
        let rewrap = std::mem::replace(&mut self.wrap, wrap) != wrap;
        self.scrolled = self.editor.update(cx, |editor, cx| {
            if new.placeholder != old.placeholder {
                editor.set_placeholder(new.placeholder.unwrap_or_default(), window, cx);
            }
            if rewrap {
                editor.set_soft_wrap(wrap, window, cx);
            }
            if editor.language_name() != language {
                editor.set_highlighter(language, cx);
            }
            // Pasted text can have other line ends.
            if same(editor.text(), &text) || kept && (editor.is_composing() || unix_lines(&editor.text().to_string()) == text) {
                return scrolled;
            }
            if editable {
                replace(editor, &text, 0, window, cx);
                return None;
            }
            let grown = text.get(..editor.text().len()).is_some_and(|start| same(editor.text(), start));
            let (selected, scroll) = (editor.selected_range(), scrolled.unwrap_or_else(|| editor.scroll_offset()));
            editor.set_value(text, window, cx);
            grown.then(|| {
                editor.set_selected_range(selected, cx);
                editor.set_scroll_offset(scroll, cx);
                scroll
            })
        });
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| editor.focus(window, cx));
    }

    fn on_input(&mut self, event: &InputEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = &self.id else { return };
        match event {
            InputEvent::Change => {
                let editor = self.editor.read(cx);
                let text = editor.text();
                if text.len() <= MAX_CODE || text.chars().count() <= MAX_CODE {
                    return self.part.set_value(id, text.to_string().into(), cx);
                }
                // The text before this change, with the cursor at the same distance from the end.
                let from_end = text.len() - editor.cursor();
                let before = shown_text(&self.part, &code(&self.part, &self.page), cx);
                let cursor = before.floor_char_boundary(before.len().saturating_sub(from_end));
                self.editor.update(cx, |editor, cx| replace(editor, &before, cursor, window, cx));
                struct TooLong;
                let note = Notification::warning(t!("The limit is 1,000,000 characters.")).id::<TooLong>();
                toast::push(window, note, cx);
            }
            InputEvent::PressEnter { secondary: true, .. } if !self.editor.read(cx).is_composing() => {
                if let Some(submit) = code(&self.part, &self.page).submit {
                    self.editor.update(cx, |editor, cx| editor.dismiss_lsp_overlays(cx));
                    self.part.run("submit", &submit, cx);
                }
            }
            _ => {}
        }
    }

    /// Gives a key to the open menu, before the library does so and lets it go on: Enter would also arrive as a line
    /// break, and Escape also close what is around the editor.
    fn on_menu_key(&mut self, key: Box<dyn Action>, window: &mut Window, cx: &mut Context<Self>) {
        let taken = self.editor.update(cx, |editor, cx| {
            editor.completion_menu_state().open && editor.route_overlay_action(key, window, cx)
        });
        if taken {
            if let Some(completer) = &self.completer {
                completer.forget();
            }
            cx.stop_propagation();
        }
    }
}

/// What is selected in `editor`, in UTF-16 units of `value`: the same text, but maybe with other line ends.
pub fn selection(editor: &EditorState, value: &str) -> Selection {
    /// The length of each character, with a `\r\n` as one.
    fn lengths(chars: impl Iterator<Item = char>) -> impl Iterator<Item = usize> {
        let mut chars = chars.peekable();
        std::iter::from_fn(move || {
            let c = chars.next()?;
            Some(if c == '\r' && chars.next_if_eq(&'\n').is_some() { 2 } else { c.len_utf16() })
        })
    }
    let at = |byte: usize| lengths(value.chars()).take(lengths(editor.text().slice(..byte).chars()).count()).sum();
    let range = editor.selected_range();
    let (start, end) = (at(range.start), at(range.end));
    Selection { start, end, cursor: if editor.is_selection_reversed() { start } else { end } }
}

fn code(part: &Part, page: &Page) -> Code {
    match part.body(page) {
        Some(Body::Code(code)) => code.clone(),
        _ => Code::default(),
    }
}

/// What the user typed so far, or what the page has. The editor would show the `\r` of line ends.
fn shown_text(part: &Part, code: &Code, cx: &App) -> String {
    let typed = code.id.as_ref().and_then(|id| part.value(id, cx));
    let text = typed.as_ref().and_then(|value| value.as_str()).unwrap_or(&code.text);
    unix_lines(text)
}

fn unix_lines(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// Also tells whether it wraps.
fn editor(part: &Part, code: &Code, window: &mut Window, cx: &mut Context<ExtCode>) -> (Entity<EditorState>, bool, [Subscription; 2]) {
    let text = shown_text(part, code, cx);
    let wrap = wraps(code, &text);
    let indent = code_indent::detect(&text, "");
    let editor = cx.new(|cx| {
        let mut state = EditorState::new(window, cx)
            .language(language(code.language.as_deref(), &text))
            .soft_wrap(wrap)
            .placeholder(code.placeholder.clone().unwrap_or_default())
            .replaceable(code.id.is_some())
            .default_value(text);
        state.set_tab_size(TabSize { tab_size: indent.size, hard_tabs: indent.hard_tabs }, cx);
        state
    });
    let typed = cx.subscribe_in(&editor, window, |this, _, event: &InputEvent, window, cx| this.on_input(event, window, cx));
    // The library leaves the menu open then.
    let composed = cx.observe(&editor, |_, editor, cx| {
        let editor_now = editor.read(cx);
        if editor_now.is_composing() && editor_now.completion_menu_state().open {
            editor.update(cx, |editor, cx| editor.dismiss_completion_overlay(cx));
        }
    });
    (editor, wrap, [typed, composed])
}

fn wraps(code: &Code, text: &str) -> bool {
    code.wrap || text.lines().any(|line| line.len() > MAX_UNWRAPPED)
}

/// Replaces the text as one step that can be undone.
fn replace(editor: &mut EditorState, text: &str, cursor: usize, window: &mut Window, cx: &mut Context<EditorState>) {
    // It would otherwise take the place of the composed text.
    if editor.is_composing() {
        gpui::EntityInputHandler::unmark_text(editor, window, cx);
    }
    editor.replace_all(text.to_owned(), window, cx);
    editor.set_selected_range(cursor..cursor, cx);
}

fn same(rope: &Rope, text: &str) -> bool {
    rope.len() == text.len() && *rope == *text
}

/// The highlighter's name for what an extension calls a language: its name or a file's ending.
fn language(name: Option<&str>, text: &str) -> SharedString {
    let name = name.unwrap_or_default().trim().trim_start_matches('.').to_ascii_lowercase();
    if name.is_empty() || text.len() > MAX_COLOURED {
        return "text".into();
    }
    match (code_text::language(&format!("x.{name}")), name.as_str()) {
        ("text", "shell" | "shellscript") => "bash".into(),
        ("text", "golang") => "go".into(),
        ("text", _) => LanguageRegistry::singleton().language(&name).map_or("text".into(), |config| config.name),
        (known, _) => known.into(),
    }
}

impl Render for ExtCode {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The editor scrolls there now.
        self.scrolled = None;
        let t = tokens(cx);
        let readonly = self.id.is_none();
        let name = self.page.title.clone().unwrap_or_else(|| t!("Code").into());
        // The find bar is in the same corner.
        let copy = readonly && !self.editor.read(cx).search_session().open;
        let editor = self.editor.clone();
        div()
            .id("ext-code")
            .debug_selector(|| "ext-code".into())
            .group("ext-code")
            .key_context("ExtCode")
            .capture_action(cx.listener(|this, key: &Enter, window, cx| this.on_menu_key(key.boxed_clone(), window, cx)))
            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                this.on_menu_key(Box::new(Enter { secondary: false, shift: false }), window, cx);
            }))
            .capture_action(cx.listener(|this, key: &Escape, window, cx| this.on_menu_key(key.boxed_clone(), window, cx)))
            .relative()
            .size_full()
            .bg(t.bg)
            .text_color(t.text)
            .child(Editor::new(&self.editor).h(relative(1.)).bordered(false).appearance(false).readonly(readonly).aria_label(name))
            .when(copy, |this| {
                this.child(
                    div()
                        .debug_selector(|| "ext-code-copy".into())
                        .track_focus(&self.copy_focus)
                        .absolute()
                        .top(px(6.))
                        .right(px(14.))
                        .rounded(px(6.))
                        .bg(t.surface_2)
                        .text_color(t.muted)
                        .opacity(0.)
                        .group_hover("ext-code", |s| s.opacity(1.))
                        .in_focus(|s| s.opacity(1.))
                        .child(
                            Clipboard::new("ext-code-copy")
                                .small()
                                .tooltip(t!("Copy"))
                                .accessibility_label(t!("Copy"))
                                .value_fn(move |_, cx| editor.read(cx).value()),
                        ),
                )
            })
    }
}

#[cfg(test)]
pub mod tests {
    use std::{
        prelude::v1::test,
        time::{Duration, Instant},
    };

    use gpui::{ClipboardItem, Modifiers, TestAppContext, VisualTestContext, point};
    use gpui_component::Root;
    use serde_json::{Value, json};

    use super::*;
    use crate::ext_host::tests::{FakeExtApi, shown_part};

    struct Shown<'a> {
        view: Entity<ExtCode>,
        api: Rc<FakeExtApi>,
        /// How often the page was sent again.
        sent: usize,
        cx: &'a mut VisualTestContext,
    }

    fn page(body: Value) -> Value {
        let mut page = json!({ "version": 0, "body": body });
        page["body"]["type"] = "code".into();
        page
    }

    fn show(body: Value, cx: &mut TestAppContext) -> Shown<'_> {
        cx.update(gpui_component::init);
        cx.update(bind_keys);
        let (part, page, api) = shown_part(page(body), "", cx);
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let shown = cx.new(|cx| ExtCode::new(part, page, window, cx));
            view = Some(shown.clone());
            Root::new(shown, window, cx)
        });
        let view = view.unwrap();
        view.update_in(cx, |view, window, cx| view.focus(window, cx));
        cx.run_until_parked();
        Shown { view, api, sent: 0, cx }
    }

    impl Shown<'_> {
        fn text(&self) -> String {
            self.view.read_with(self.cx, |view, cx| view.editor.read(cx).text().to_string())
        }

        fn value(&self) -> Option<Value> {
            self.view.read_with(self.cx, |view, cx| view.part.value("q", cx))
        }

        fn cursor(&self) -> usize {
            self.view.read_with(self.cx, |view, cx| view.editor.read(cx).cursor())
        }

        fn scroll(&self) -> Point<Pixels> {
            self.view.read_with(self.cx, |view, cx| view.editor.read(cx).scroll_offset())
        }

        /// The extension sends the page again, to the host and from there to the view.
        fn send(&mut self, version: u32, body: Value) {
            self.sent += 1;
            let mut page = page(body);
            page["version"] = version.into();
            let (part, later) = (self.view.read_with(self.cx, |view, _| view.part.clone()), 60 * self.sent as u64);
            let call = self.api.call_count();
            let now = Instant::now() + Duration::from_secs(later);
            part.host.update(self.cx, |host, cx| {
                host.set_clock(Rc::new(move || now));
                host.retry_page(&part.key.ext, &part.key.view, &part.key.key, cx);
            });
            self.cx.run_until_parked();
            self.api.resolve_call(call, Ok(page));
            self.cx.run_until_parked();
            let shown = part.host.read_with(self.cx, |host, _| host.page(&part.key.ext, &part.key.view, &part.key.key));
            self.view.update_in(self.cx, |view, window, cx| view.set_page(shown.page.unwrap(), window, cx));
            self.cx.run_until_parked();
        }

        fn keys(&mut self, mac: &str, other: &str) {
            self.cx.simulate_keystrokes(if cfg!(target_os = "macos") { mac } else { other });
            self.cx.run_until_parked();
        }

        fn key(&mut self, keys: &str) {
            self.keys(keys, keys);
        }

        fn typed(&mut self, text: &str) {
            self.cx.simulate_input(text);
            self.cx.run_until_parked();
        }

        /// How often completions were asked for.
        fn asked(&self) -> usize {
            self.api.completed().len()
        }

        /// Answers the last question.
        fn answer(&mut self, found: Value) {
            self.api.resolve_call(self.api.completed().last().expect("nothing was asked").0, Ok(found));
            self.cx.run_until_parked();
        }

        /// The labels of the open menu.
        fn menu(&self) -> Vec<String> {
            self.view.read_with(self.cx, |view, cx| {
                let menu = view.editor.read(cx).completion_menu_state();
                menu.items.iter().filter(|_| menu.open).map(|item| item.label.clone()).collect()
            })
        }

        fn select(&mut self, range: std::ops::Range<usize>, reversed: bool) {
            self.view.update(self.cx, |view, cx| {
                view.editor.update(cx, |editor, cx| editor.set_selected_range_with_direction(range, reversed, cx));
            });
            self.cx.run_until_parked();
        }

        fn logs(&self) -> Vec<String> {
            self.view.read_with(self.cx, |view, cx| {
                view.part.host.read(cx).logs(&view.part.key.ext).iter().map(|entry| entry.text.to_string()).collect()
            })
        }
    }

    impl ExtCode {
        pub fn editor(&self) -> &Entity<EditorState> {
            &self.editor
        }
    }

    fn sql(text: &str) -> Value {
        let complete = json!({ "id": "sql", "triggers": ["."] });
        json!({ "id": "q", "text": text, "complete": complete, "submit": { "command": "run" } })
    }

    #[test]
    fn languages_go_by_name_and_by_ending() {
        let known = [
            ("rust", "rust"),
            ("rs", "rust"),
            (".rs", "rust"),
            ("JSON", "json"),
            ("ts", "typescript"),
            ("typescript", "typescript"),
            ("tsx", "tsx"),
            ("javascript", "javascript"),
            ("python", "python"),
            ("yml", "yaml"),
            ("markdown", "markdown"),
            ("shell", "bash"),
            ("c++", "cpp"),
            ("golang", "go"),
            ("text", "text"),
            ("no-such-language", "text"),
            ("", "text"),
        ];
        for (name, expected) in known {
            assert_eq!(language(Some(name), "").as_ref(), expected, "{name}");
        }
        assert_eq!(language(None, "").as_ref(), "text");
        assert_eq!(language(Some("json"), &"1".repeat(MAX_COLOURED + 1)).as_ref(), "text");
    }

    #[gpui::test]
    fn code_without_an_id_is_only_to_read_and_copy(cx: &mut TestAppContext) {
        let mut w = show(json!({ "text": "select 1;\nselect 2;", "submit": { "command": "run" } }), cx);
        w.cx.simulate_input("typed");
        w.keys("backspace enter cmd-enter cmd-s", "backspace enter ctrl-enter ctrl-s");
        assert_eq!(w.text(), "select 1;\nselect 2;");
        assert!(w.api.commands().is_empty());

        w.keys("cmd-a cmd-c", "ctrl-a ctrl-c");
        let copied = |cx: &mut VisualTestContext| cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied(w.cx).as_deref(), Some("select 1;\nselect 2;"));

        w.cx.write_to_clipboard(ClipboardItem::new_string("before".into()));
        w.keys("cmd-v", "ctrl-v");
        assert_eq!(w.text(), "select 1;\nselect 2;");
        let button = w.cx.debug_bounds("ext-code-copy").unwrap();
        w.cx.simulate_click(button.center(), Modifiers::none());
        assert_eq!(copied(w.cx).as_deref(), Some("select 1;\nselect 2;"));

        // The find bar opens in the button's place.
        w.keys("cmd-f", "ctrl-f");
        assert!(w.view.read_with(w.cx, |view, cx| view.editor.read(cx).search_session().open));
        assert!(w.cx.debug_bounds("ext-code-copy").is_none());
    }

    #[gpui::test]
    fn text_that_only_grew_keeps_the_scroll(cx: &mut TestAppContext) {
        let lines = |n: usize| (0..n).map(|n| format!("line {n}\n")).collect::<String>();
        let mut w = show(json!({ "text": lines(500) }), cx);
        let down = point(px(0.), px(-1000.));
        w.view.update(w.cx, |view, cx| view.editor.update(cx, |editor, cx| editor.set_scroll_offset(down, cx)));
        w.cx.run_until_parked();
        assert_eq!(w.scroll(), down);
        w.send(0, json!({ "text": lines(500) }));
        assert_eq!(w.scroll(), down);
        w.send(0, json!({ "text": lines(900) }));
        assert_eq!((w.scroll(), w.text().lines().count()), (down, 900));
        w.send(0, json!({ "text": "another" }));
        assert_eq!((w.scroll().y, w.text().as_str()), (px(0.), "another"));
    }

    #[gpui::test]
    fn typed_text_goes_to_the_host_and_with_the_command(cx: &mut TestAppContext) {
        let submit = json!({ "command": "run", "args": 1 });
        let mut w = show(json!({ "id": "q", "text": "", "language": "sql", "submit": submit }), cx);
        w.cx.simulate_input("select 1");
        assert_eq!((w.text().as_str(), w.value()), ("select 1", Some("select 1".into())));
        w.keys("cmd-s", "ctrl-s");
        assert_eq!(w.text(), "select 1");
        w.keys("cmd-enter cmd-enter", "ctrl-enter ctrl-enter");
        // Only once while it runs.
        assert_eq!(w.api.commands(), [("run".into(), json!(1), json!({ "q": "select 1" }))]);
        assert_eq!(w.text(), "select 1");
        assert!(w.cx.debug_bounds("ext-code-copy").is_none());

        w.api.resolve_call(1, Ok(Value::Null));
        w.cx.run_until_parked();
        w.keys("enter cmd-enter", "enter ctrl-enter");
        assert_eq!(w.api.commands()[1].2, json!({ "q": "select 1\n" }));
    }

    #[gpui::test]
    fn a_page_sent_again_keeps_what_was_typed(cx: &mut TestAppContext) {
        let code = |text: &str| json!({ "id": "q", "text": text });
        let mut w = show(code("ab"), cx);
        w.cx.simulate_input("x");
        w.send(0, code("ab"));
        assert_eq!((w.text().as_str(), w.cursor()), ("xab", 1));
        w.cx.simulate_input("y");
        assert_eq!((w.text().as_str(), w.value()), ("xyab", Some("xyab".into())));
        w.keys("cmd-z", "ctrl-z");
        assert_ne!(w.text(), "xyab", "undo goes on over it");

        // Another version replaces it, as a step to undo.
        w.cx.simulate_input("z");
        let typed = w.text();
        w.send(1, code("ab"));
        assert_eq!((w.text().as_str(), w.value()), ("ab", Some("ab".into())));
        w.keys("cmd-z", "ctrl-z");
        assert_eq!((w.text(), w.value()), (typed.clone(), Some(typed.into())));

        // The ends of its lines are no difference.
        w.send(2, code("a\r\nb"));
        w.keys("right", "right");
        w.send(2, code("a\r\nb"));
        assert_eq!((w.text().as_str(), w.cursor()), ("a\nb", 1));

        w.cx.write_to_clipboard(ClipboardItem::new_string("1\r\n2".into()));
        w.keys("cmd-v", "ctrl-v");
        let (typed, cursor) = (w.text(), w.cursor());
        w.send(2, code("a\r\nb"));
        assert_eq!((w.text(), w.cursor()), (typed, cursor));

        // Without the id it is another, read-only text that still has the keyboard.
        w.send(2, json!({ "text": "ab" }));
        w.cx.simulate_input("x");
        assert_eq!(w.text(), "ab");
        w.send(2, code("ab"));
        w.cx.simulate_input("x");
        assert_eq!(w.text(), "xab");
    }

    #[gpui::test]
    fn text_being_composed_survives_a_page_sent_again(cx: &mut TestAppContext) {
        use gpui::EntityInputHandler as _;
        let code = json!({ "id": "q", "text": "", "submit": { "command": "run" } });
        let mut w = show(code.clone(), cx);
        let editor = w.view.read_with(w.cx, |view, _| view.editor.clone());
        editor.update_in(w.cx, |editor, window, cx| editor.replace_and_mark_text_in_range(None, "하", None, window, cx));
        w.send(0, code);
        w.keys("cmd-enter", "ctrl-enter");
        assert_eq!(w.text(), "하");
        assert!(editor.read_with(w.cx, |editor, _| editor.is_composing()));
        assert!(w.api.commands().is_empty());
    }

    #[gpui::test]
    fn more_than_the_limit_is_not_taken(cx: &mut TestAppContext) {
        let full = format!("{}가나", "a".repeat(MAX_CODE - 3));
        let mut w = show(json!({ "id": "q", "text": full }), cx);
        w.cx.simulate_input("b");
        assert_eq!(w.value().unwrap().as_str().unwrap().chars().count(), MAX_CODE);
        w.cx.write_to_clipboard(ClipboardItem::new_string("pasted".into()));
        w.keys("cmd-v", "ctrl-v");
        let expected = format!("b{full}");
        assert!(w.text() == expected && w.value() == Some(expected.into()));
        assert_eq!(w.cursor(), 1);
    }

    #[gpui::test]
    fn big_texts_open(cx: &mut TestAppContext) {
        let lines = "{\"name\": \"value\", \"n\": [1, 2, 3]}\n".repeat(MAX_CODE / 36);
        let one_line = lines.replace('\n', " ");
        for (text, wrap) in [(&lines, false), (&lines, true), (&one_line, false), (&one_line, true)] {
            let w = show(json!({ "text": text, "language": "json", "wrap": wrap }), cx);
            assert!(w.text() == *text);
            assert_eq!(w.view.read_with(w.cx, |view, _| view.wrap), wrap || text == &one_line);
        }
    }

    #[gpui::test]
    fn completions_are_asked_for_once_in_a_word(cx: &mut TestAppContext) {
        let mut w = show(sql(""), cx);
        w.typed("s");
        let (_, completer, code) = w.api.completed().pop().unwrap();
        assert_eq!((completer.as_str(), code.view.as_str(), code.key.as_str(), code.id.as_str()), ("sql", "todos", "", "q"));
        assert_eq!((code.text.as_str(), code.offset, code.params), ("s", 1, Value::Null));
        // It goes on before and after the answer.
        w.typed("e");
        w.answer(json!(["from", "select", "SET", "users", "base"]));
        assert_eq!((w.menu(), w.asked()), (vec!["select".to_owned(), "SET".into(), "users".into(), "base".into()], 1));
        w.typed("l");
        assert_eq!((w.menu(), w.asked()), (vec!["select".to_owned()], 1));
        w.key("backspace");
        assert_eq!((w.menu().len(), w.asked()), (4, 1));
        w.key("backspace backspace");
        assert!(w.menu().is_empty());

        // Another word, a trigger, a number and other characters.
        w.typed("u");
        assert_eq!(w.asked(), 2);
        w.answer(json!(["users"]));
        assert_eq!(w.menu(), ["users"]);
        w.typed(".");
        assert_eq!((w.asked(), w.menu()), (3, vec![]));
        w.answer(json!(["id", "name"]));
        assert_eq!(w.menu(), ["id", "name"]);
        w.typed("n");
        assert_eq!((w.asked(), w.menu()), (3, vec!["name".to_owned()]));
        w.typed(" 12 =(");
        assert_eq!((w.asked(), w.menu()), (3, vec![]));
        w.key("ctrl-space");
        assert_eq!(w.asked(), 4);
        w.answer(json!(["a", "b"]));
        assert_eq!(w.menu(), ["a", "b"]);

        // Pasted text isn't typed.
        w.key("escape");
        w.cx.write_to_clipboard(ClipboardItem::new_string("pasted".into()));
        w.keys("cmd-v", "ctrl-v");
        assert_eq!((w.asked(), w.menu()), (4, vec![]));
    }

    #[gpui::test]
    fn an_answer_for_another_place_is_dropped(cx: &mut TestAppContext) {
        let mut w = show(sql("one two"), cx);
        w.typed("a");
        w.key("right");
        w.answer(json!(["and"]));
        assert!(w.menu().is_empty());
        w.typed("b");
        assert_eq!(w.asked(), 2, "the same word, but the cursor is elsewhere in it");
        w.typed(" ");
        w.answer(json!(["about"]));
        assert!(w.menu().is_empty());

        // The extension stopped meanwhile.
        w.typed("c");
        let host = w.view.read_with(w.cx, |view, _| view.part.host.clone());
        let stopped = baton_bridge::ExtEvent::Stopped { ext: "todo-ext".into(), error: "boom".into() };
        host.update(w.cx, |host, cx| host.on_event(stopped, cx));
        w.answer(json!(["cast"]));
        assert!(w.menu().is_empty());
        w.typed(" d");
        assert_eq!(w.asked(), 3, "it doesn't run");
    }

    #[gpui::test]
    fn a_chosen_completion_replaces_what_it_says(cx: &mut TestAppContext) {
        let mut w = show(sql(""), cx);
        w.typed("가😀 pub.");
        let code = w.api.completed().pop().unwrap().2;
        assert_eq!((code.text.as_str(), code.offset), ("가😀 pub.", 8));
        w.typed("us");
        // It replaces up to where the cursor is when it is chosen.
        w.answer(json!([{ "label": "pub.users", "insert": "\"pub\".\"users\"", "from": 4, "kind": "table", "detail": "table", "info": "**all**" }]));
        w.view.read_with(w.cx, |view, cx| {
            let item = &view.editor.read(cx).completion_menu_state().items[0];
            assert_eq!(item.kind, Some(baton_bridge::lsp::types::CompletionItemKind::STRUCT));
            assert_eq!(item.detail.as_deref(), Some("table"));
            assert!(item.documentation.is_some());
        });
        w.key("enter");
        assert_eq!((w.text().as_str(), w.menu()), ("가😀 \"pub\".\"users\"", vec![]));
        assert_eq!(w.value(), Some("가😀 \"pub\".\"users\"".into()));
        assert_eq!(w.cursor(), w.text().len());
        w.keys("cmd-z", "ctrl-z");
        assert_eq!(w.text(), "가😀 pub.us", "one step to undo");

        // Tab too, and what only inserts is a step of its own.
        w.typed(".");
        w.answer(json!(["first", "second"]));
        w.key("down tab");
        assert_eq!(w.text(), "가😀 pub.us.second");
        w.keys("cmd-z", "ctrl-z");
        assert_eq!(w.text(), "가😀 pub.us.");

        // Hangul is a word like any other.
        w.typed(" 이");
        w.typed("름");
        w.answer(json!(["이름표", "주소"]));
        assert_eq!(w.menu(), ["이름표"]);
        w.key("enter");
        assert_eq!(w.text(), "가😀 pub.us. 이름표");
        assert!(w.api.commands().is_empty());
    }

    #[gpui::test]
    fn line_ends_of_pasted_text_do_not_move_completions(cx: &mut TestAppContext) {
        let mut w = show(sql(""), cx);
        w.cx.write_to_clipboard(ClipboardItem::new_string("a\r\n가\r\n".into()));
        w.keys("cmd-v", "ctrl-v");
        w.typed("x.");
        let code = w.api.completed().pop().unwrap().2;
        assert_eq!((code.text.as_str(), code.offset), ("a\n가\nx.", 6));
        w.typed("y");
        w.answer(json!([{ "label": "x.yes", "from": 4 }, { "label": "가 x.y all", "from": 2, "insert": "!" }]));
        assert_eq!(w.menu()[0], "x.yes");
        w.key("enter");
        assert_eq!(w.text(), "a\r\n가\r\nx.yes");
    }

    #[gpui::test]
    fn submit_and_escape_close_the_menu_without_choosing(cx: &mut TestAppContext) {
        let mut w = show(sql(""), cx);
        w.typed("se");
        w.answer(json!(["select"]));
        assert_eq!(w.menu(), ["select"]);
        w.keys("cmd-enter", "ctrl-enter");
        assert_eq!((w.text().as_str(), w.menu()), ("se", vec![]));
        assert_eq!(w.api.commands(), [("run".into(), Value::Null, json!({ "q": "se" }))]);

        w.key("ctrl-space");
        w.answer(json!(["select"]));
        let escaped = Rc::new(std::cell::Cell::new(0));
        let heard = escaped.clone();
        w.cx.update(|_, cx| {
            cx.on_action(move |_: &Escape, _| heard.set(heard.get() + 1));
        });
        assert_eq!(w.menu(), ["select"]);
        w.key("escape");
        assert_eq!((w.text().as_str(), w.menu(), escaped.get()), ("se", vec![], 0));
        w.key("backspace");
        assert!(w.menu().is_empty(), "deleting doesn't open it again");
        w.key("enter");
        assert_eq!(w.text(), "s\n");
    }

    #[gpui::test]
    fn code_that_cannot_be_completed_asks_nothing(cx: &mut TestAppContext) {
        let complete = json!({ "id": "sql", "triggers": ["."] });
        let mut w = show(json!({ "text": "a", "complete": complete }), cx);
        w.typed("b.");
        w.key("ctrl-space");
        assert_eq!(w.asked(), 0);

        let mut w = show(json!({ "id": "q", "text": "" }), cx);
        w.typed("b.");
        w.key("ctrl-space");
        assert_eq!(w.asked(), 0);
        // Until the page says otherwise.
        w.send(0, json!({ "id": "q", "text": "", "complete": complete }));
        w.typed("c");
        assert_eq!((w.text().as_str(), w.asked()), ("b.c", 1));
        w.answer(json!(["count"]));
        assert_eq!(w.menu(), ["count"]);
        w.send(0, json!({ "id": "q", "text": "", "complete": complete }));
        assert_eq!(w.menu(), ["count"], "the same page changes nothing");
        w.send(0, json!({ "id": "q", "text": "", "complete": { "id": "other" } }));
        assert!(w.menu().is_empty());
        w.typed("o");
        assert_eq!(w.api.completed().last().unwrap().1, "other");
        w.send(0, json!({ "id": "q", "text": "" }));
        w.answer(json!(["count"]));
        w.typed("u n");
        assert_eq!((w.asked(), w.menu()), (2, vec![]));
    }

    #[gpui::test]
    fn there_is_no_menu_while_text_is_composed(cx: &mut TestAppContext) {
        use gpui::EntityInputHandler as _;
        let mut w = show(sql(""), cx);
        let editor = w.view.read_with(w.cx, |view, _| view.editor.clone());
        w.typed("a");
        w.answer(json!(["a하", "ab"]));
        assert_eq!(w.menu().len(), 2);
        let mark = |w: &mut Shown| {
            editor.update_in(w.cx, |editor, window, cx| editor.replace_and_mark_text_in_range(None, "하", None, window, cx));
            w.cx.run_until_parked();
        };
        mark(&mut w);
        assert_eq!((w.menu(), w.asked()), (vec![], 1));
        w.key("ctrl-space");
        assert_eq!(w.asked(), 1);
        editor.update_in(w.cx, |editor, window, cx| editor.replace_text_in_range(None, "하", window, cx));
        w.cx.run_until_parked();
        assert_eq!((w.text().as_str(), w.menu(), w.asked()), ("a하", vec!["a하".to_owned()], 1));
    }

    #[gpui::test]
    fn wrong_and_long_answers_are_noted_once(cx: &mut TestAppContext) {
        let mut w = show(sql(""), cx);
        for _ in 0..2 {
            w.typed("a");
            w.answer(json!({ "no": "list" }));
            assert!(w.menu().is_empty());
            w.typed(" ");
        }
        assert_eq!(w.logs(), ["sql: The completions must be a list."]);
        let many: Vec<String> = (0..6_000).map(|n| format!("column_{n}")).collect();
        for _ in 0..2 {
            w.typed("c");
            w.answer(json!(many));
            assert_eq!((w.menu().len(), w.menu()[0].as_str()), (200, "column_0"));
            // All of them are searched.
            w.typed("olumn_4999");
            assert_eq!(w.menu(), ["column_4999"]);
            w.typed(" ");
        }
        assert_eq!(w.logs()[1..], ["sql: Only the first 5000 completions are used."]);
    }

    #[gpui::test]
    fn a_command_gets_what_is_selected_when_it_is_started(cx: &mut TestAppContext) {
        let units = |value: &Value, at: &Value| {
            let all: Vec<u16> = value.as_str().unwrap().encode_utf16().collect();
            let place = |name: &str| at["q"][name].as_u64().unwrap() as usize;
            (String::from_utf16(&all[place("start")..place("end")]).unwrap(), place("cursor") == place("start"))
        };
        let run = |w: &mut Shown| {
            let call = w.api.call_count();
            w.keys("cmd-enter", "ctrl-enter");
            w.api.resolve_call(call, Ok(Value::Null));
            w.cx.run_until_parked();
            units(&w.api.commands().last().unwrap().2["q"], w.api.selections().last().unwrap())
        };
        // The page's own text, which the editor shows without the `\r`.
        let mut w = show(json!({ "id": "q", "text": "가\r\n😀b\r\nend", "submit": { "command": "run" } }), cx);
        assert_eq!(w.text(), "가\n😀b\nend");
        assert_eq!(run(&mut w), (String::new(), true));
        w.select(0.."가\n😀b".len(), true);
        assert_eq!(run(&mut w), ("가\r\n😀b".to_owned(), true));
        w.select("가\n".len().."가\n😀b\n".len(), false);
        assert_eq!(run(&mut w), ("😀b\r\n".to_owned(), false));
        // Typed over, so that it is the editor's.
        w.typed("한");
        w.select("가".len().."가\n한e".len(), false);
        assert_eq!(run(&mut w), ("\n한e".to_owned(), false));

        // One that has to wait for the extension keeps what was selected then.
        let part = w.view.read_with(w.cx, |view, _| view.part.clone());
        let event = |event: baton_bridge::ExtEvent, w: &mut Shown| {
            part.host.update(w.cx, |host, cx| host.on_event(event, cx));
            w.cx.run_until_parked();
        };
        event(baton_bridge::ExtEvent::Stopped { ext: "todo-ext".into(), error: "boom".into() }, &mut w);
        w.keys("cmd-enter", "ctrl-enter");
        w.select(0..0, false);
        event(baton_bridge::ExtEvent::Started { ext: "todo-ext".into() }, &mut w);
        assert_eq!(units(&w.api.commands().last().unwrap().2["q"], w.api.selections().last().unwrap()).0, "\n한e");

        // From the palette, and once the view is gone.
        part.host.update(w.cx, |host, cx| host.run_command("todo-ext", "run", Value::Null, false, cx)).detach();
        assert_eq!(w.api.selections().last(), Some(&json!({})));
        let gone = w.view.downgrade();
        let api = w.api.clone();
        w.cx.update(|window, cx| {
            drop(w.view);
            window.replace_root(cx, |window, cx| Root::new(cx.new(|_| gpui::Empty), window, cx));
        });
        w.cx.run_until_parked();
        assert!(gone.upgrade().is_none());
        w.cx.update(|_, cx| part.run("button", &serde_json::from_value(json!({ "command": "run" })).unwrap(), cx));
        assert_eq!(api.selections().last(), Some(&json!({})));
    }
}
