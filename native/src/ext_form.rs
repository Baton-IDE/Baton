//! Forms of an extension's page (`Body::Form`). The host holds the values: they go there as they are typed, and a page
//! that was sent again changes only the fields whose value there is another one.

use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

use baton_ext::{
    manifest::Place,
    page::{Body, CheckField, Choice, Field, Form, Invoke, MAX_FIELD, MAX_TEXT, Page, SelectField, TextField, Tone},
};
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable as _, Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    input::{Enter, IndentInline, Input, InputContentType, InputEvent, InputState, OutdentInline, Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenuItem},
    scroll::ScrollableElement as _,
};

use crate::{
    ext_part::Part,
    ext_view::{icon_by_name, tone_color},
    theme::{text, tokens},
};

const KEY_CONTEXT: &str = "ExtForm";
const MAX_WIDTH: f32 = 720.;
const SMALL_WIDTH: f32 = 110.;
/// Below it a field of a row goes to the next line.
const FIELD_MIN: f32 = 150.;
/// Rows of a field of several lines.
const ROWS: (usize, usize) = (3, 12);

actions!(baton_ext_form, [Submit]);

pub fn bind_keys(cx: &mut App) {
    let keys = if cfg!(target_os = "macos") { "cmd-enter" } else { "ctrl-enter" };
    cx.bind_keys([KeyBinding::new(keys, Submit, Some(KEY_CONTEXT))]);
}

#[derive(Clone)]
enum TextInput {
    Line(Entity<InputState>),
    Lines(Entity<TextareaState>),
}

macro_rules! each_input {
    ($self:expr, $state:ident => $body:expr) => {
        match $self {
            TextInput::Line($state) => $body,
            TextInput::Lines($state) => $body,
        }
    };
}

impl TextInput {
    fn text(&self, cx: &App) -> SharedString {
        each_input!(self, state => state.read(cx).value())
    }

    fn is_composing(&self, cx: &App) -> bool {
        each_input!(self, state => state.read(cx).is_composing())
    }

    fn set_text(&self, text: &str, window: &mut Window, cx: &mut App) {
        each_input!(self, state => state.update(cx, |state, cx| state.set_value(text.to_owned(), window, cx)));
    }

    /// Takes away what is more than `max` characters: what was typed or pasted last.
    fn limit(&self, max: usize, window: &mut Window, cx: &mut App) {
        each_input!(self, state => state.update(cx, |state, cx| {
            if state.text().len() <= max || state.is_composing() {
                return;
            }
            let text = state.value();
            let cursor = state.selected_range().end;
            if let Some(range) = surplus(&text, cursor, max) {
                state.replace_text_in_range(Some(range), "", window, cx);
            }
        }));
    }
}

/// The UTF-16 range before the `cursor` to take out of `text`, so that `max` characters are left.
fn surplus(text: &str, cursor: usize, max: usize) -> Option<std::ops::Range<usize>> {
    let over = text.chars().count().checked_sub(max).filter(|over| *over > 0)?;
    let typed = text.get(..cursor).filter(|typed| typed.chars().count() >= over).unwrap_or(text);
    let (start, _) = typed.char_indices().rev().nth(over - 1)?;
    let units = |text: &str| text.encode_utf16().count();
    Some(units(&typed[..start])..units(typed))
}

struct TextEntry {
    input: TextInput,
    password: bool,
    placeholder: SharedString,
    /// What the host was told or told us last.
    known: SharedString,
    _subscriptions: [Subscription; 2],
}

pub struct ExtForm {
    part: Part,
    page: Rc<Page>,
    texts: HashMap<String, TextEntry>,
    /// Commands of `change` to run once more, as the value changed again while they ran.
    again: HashMap<String, Invoke>,
    scroll: ScrollHandle,
    focus: FocusHandle,
    _host: Subscription,
}

impl ExtForm {
    pub fn new(part: Part, page: Rc<Page>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            _host: cx.observe(&part.host, |this, _, cx| this.run_again(cx)),
            part,
            page,
            texts: HashMap::new(),
            again: HashMap::new(),
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
        };
        this.sync_texts(window, cx);
        this
    }

    /// The page was sent again.
    pub fn set_page(&mut self, page: Rc<Page>, window: &mut Window, cx: &mut Context<Self>) {
        self.page = page;
        self.sync_texts(window, cx);
        cx.notify();
    }

    /// Focuses the first text that can be typed.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let first = self.form().into_iter().flat_map(|form| texts(&form.fields)).find(|field| !field.disabled);
        match first.and_then(|field| self.texts.get(&field.id)) {
            Some(entry) => each_input!(&entry.input, state => state.update(cx, |state, cx| state.focus(window, cx))),
            None => self.focus.focus(window, cx),
        }
    }

    fn form(&self) -> Option<&Form> {
        match self.part.body(&self.page) {
            Some(Body::Form(form)) => Some(form),
            _ => None,
        }
    }

    // ---- values ----

    /// Makes the inputs of the page's text fields and gives them the values of the host.
    fn sync_texts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let page = self.page.clone();
        let Some(Body::Form(form)) = self.part.body(&page) else { return };
        let mut last = std::mem::take(&mut self.texts);
        for field in texts(&form.fields) {
            if field.id.is_empty() || self.texts.contains_key(&field.id) {
                continue;
            }
            let value: SharedString =
                self.part.value(&field.id, cx).and_then(|value| Some(value.as_str()?.to_owned())).unwrap_or_default().into();
            let lines = field.multiline && !field.password;
            let kept = last.remove(&field.id).filter(|entry| {
                entry.password == field.password && matches!(entry.input, TextInput::Lines(_)) == lines
            });
            let mut entry = kept.unwrap_or_else(|| Self::entry(field, lines, window, cx));
            let placeholder = SharedString::from(field.placeholder.clone().unwrap_or_default());
            if entry.placeholder != placeholder {
                entry.placeholder = placeholder.clone();
                each_input!(&entry.input, state => state.update(cx, |state, cx| state.set_placeholder(placeholder, window, cx)));
            }
            if entry.known != value && entry.input.text(cx) != value {
                entry.input.set_text(&value, window, cx);
                // An input of one line leaves out tabs, for example.
                let text = entry.input.text(cx);
                if text != value {
                    self.part.set_value(&field.id, text.as_str().into(), cx);
                }
                entry.known = text;
            } else {
                entry.known = value;
            }
            self.texts.insert(field.id.clone(), entry);
        }
    }

    fn entry(field: &TextField, lines: bool, window: &mut Window, cx: &mut Context<Self>) -> TextEntry {
        // The host gets every change, also a syllable that is still being composed: it is on the screen already.
        let (input, subscriptions) = if lines {
            let state = cx.new(|cx| TextareaState::new(window, cx).auto_grow(ROWS.0, ROWS.1));
            let id = field.id.clone();
            let changed = cx.observe_in(&state, window, move |this, _, window, cx| this.typed(&id, MAX_FIELD, window, cx));
            (TextInput::Lines(state), [changed, Subscription::new(|| {})])
        } else {
            let state = cx.new(|cx| InputState::new(window, cx).masked(field.password));
            let id = field.id.clone();
            let changed = cx.observe_in(&state, window, move |this, _, window, cx| this.typed(&id, MAX_TEXT, window, cx));
            // With Cmd or Ctrl it is the action [`Submit`].
            let entered = cx.subscribe(&state, |this, _, event, cx| {
                if matches!(event, InputEvent::PressEnter { secondary: false, .. }) {
                    this.submit(cx);
                }
            });
            (TextInput::Line(state), [changed, entered])
        };
        TextEntry {
            input,
            password: field.password,
            placeholder: SharedString::default(),
            known: SharedString::default(),
            _subscriptions: subscriptions,
        }
    }

    fn typed(&mut self, id: &str, max: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.texts.get_mut(id) else { return };
        let input = entry.input.clone();
        if input.text(cx) == entry.known {
            return;
        }
        input.limit(max, window, cx);
        let text = input.text(cx);
        entry.known = text.clone();
        self.part.set_value(id, text.as_str().into(), cx);
    }

    /// A select or a check has another value.
    fn choose(&mut self, id: &str, value: serde_json::Value, change: Option<&Invoke>, cx: &mut Context<Self>) {
        if self.part.value(id, cx).as_ref() == Some(&value) {
            return;
        }
        self.part.set_value(id, value, cx);
        if let Some(change) = change {
            let place = format!("change:{id}");
            if self.part.runs(&place, cx) {
                self.again.insert(place, change.clone());
            } else {
                self.part.run(&place, change, cx);
            }
        }
        cx.notify();
    }

    fn run_again(&mut self, cx: &mut Context<Self>) {
        let ready: Vec<String> = self.again.keys().filter(|place| !self.part.runs(place, cx)).cloned().collect();
        for place in ready {
            if let Some(change) = self.again.remove(&place) {
                self.part.run(&place, &change, cx);
            }
        }
    }

    fn is_composing(&self, cx: &App) -> bool {
        self.texts.values().any(|entry| entry.input.is_composing(cx))
    }

    /// Enter belongs to the input method until the syllable is done. Runs before the input, which would end it.
    fn before_enter(&mut self, _: &Enter, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_composing(cx) {
            cx.stop_propagation();
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.is_composing(cx) {
            return;
        }
        let Some(form) = self.form() else { return };
        let Some(submit) = form.submit.clone() else { return };
        // The same as a click on the button that does the same.
        match form.buttons.iter().position(|button| button.invoke == submit) {
            Some(at) if form.buttons[at].disabled => {}
            Some(at) => self.part.run(&format!("button:{at}"), &submit, cx),
            None => self.part.run("submit", &submit, cx),
        }
    }

    // ---- drawing ----

    fn fields(&self, fields: &[Field], in_row: bool, seen: &mut HashSet<String>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = tokens(cx);
        let mut drawn = Vec::new();
        for field in fields {
            // Of several with the same id only the first has a value.
            let id = match field {
                Field::Text(one) => Some(&one.id),
                Field::Select(one) => Some(&one.id),
                Field::Check(one) => Some(&one.id),
                _ => None,
            };
            if id.is_some_and(|id| id.is_empty() || !seen.insert(id.clone())) {
                continue;
            }
            let (element, small) = match field {
                Field::Text(one) => (self.text_field(one, cx), Some(one.small)),
                Field::Select(one) => (self.select_field(one, cx), Some(one.small)),
                Field::Check(one) => (self.check_field(one, cx), None),
                Field::Note { text: words, tone } => {
                    let color = if *tone == Tone::Normal { t.text_2 } else { tone_color(*tone, t) };
                    let note = div().min_w_0().text_size(text(12.)).text_color(color).child(words.clone());
                    (note.into_any_element(), Some(false))
                }
                Field::Row { fields } => {
                    let row = div().flex().flex_wrap().items_end().gap(px(8.)).children(self.fields(fields, true, seen, cx));
                    (row.into_any_element(), None)
                }
                Field::Unknown => continue,
            };
            drawn.push(match small.filter(|_| in_row) {
                Some(true) => div().flex_none().w(px(SMALL_WIDTH)).child(element).into_any_element(),
                Some(false) => div().flex_1().min_w(px(FIELD_MIN)).child(element).into_any_element(),
                None => element,
            });
        }
        drawn
    }

    fn text_field(&self, field: &TextField, cx: &mut Context<Self>) -> AnyElement {
        let Some(entry) = self.texts.get(&field.id) else { return Empty.into_any_element() };
        let name = name_of(field.label.as_ref().or(field.placeholder.as_ref()), &field.id);
        let input = match &entry.input {
            TextInput::Line(state) => {
                let input = Input::new(state).small().aria_label(name).disabled(field.disabled);
                if field.password {
                    input.content_type(InputContentType::Password).mask_toggle().into_any_element()
                } else {
                    input.into_any_element()
                }
            }
            // Tab goes on to the next field.
            TextInput::Lines(state) => div()
                .capture_action(|_: &IndentInline, window, cx| {
                    cx.stop_propagation();
                    window.focus_next(cx);
                })
                .capture_action(|_: &OutdentInline, window, cx| {
                    cx.stop_propagation();
                    window.focus_prev(cx);
                })
                .child(Textarea::new(state).small().aria_label(name).disabled(field.disabled))
                .into_any_element(),
        };
        labelled(field.label.as_ref(), &field.id, input, cx)
    }

    fn select_field(&self, field: &SelectField, cx: &mut Context<Self>) -> AnyElement {
        let value = self.part.value(&field.id, cx);
        let value = value.as_ref().and_then(|value| value.as_str()).unwrap_or_default().to_owned();
        let shown = field.options.iter().find(|choice| choice.value == value).map_or(t!("No options"), label_of).to_owned();
        let name = name_of(field.label.as_ref(), &field.id);
        let (this, id, options, change) = (cx.entity().downgrade(), field.id.clone(), field.options.clone(), field.change.clone());
        let select = Button::new(SharedString::from(format!("ext-select-{id}")))
            .outline()
            .small()
            .w_full()
            .justify_between()
            .label(shown.clone())
            .accessibility_label(format!("{name}: {shown}"))
            .dropdown_caret(true)
            .disabled(field.disabled || options.is_empty())
            .dropdown_menu(move |menu, _, _| {
                let menu = options.iter().fold(menu, |menu, choice| {
                    let (this, id, picked, change) = (this.clone(), id.clone(), choice.value.clone(), change.clone());
                    let item = PopupMenuItem::new(label_of(choice).to_owned()).checked(choice.value == value);
                    menu.item(item.on_click(move |_, _, cx| {
                        let _ = this.update(cx, |this, cx| this.choose(&id, picked.clone().into(), change.as_ref(), cx));
                    }))
                });
                menu.scrollable(true).max_h(px(320.))
            });
        labelled(field.label.as_ref(), &field.id, select, cx)
    }

    fn check_field(&self, field: &CheckField, cx: &mut Context<Self>) -> AnyElement {
        let on = self.part.value(&field.id, cx).and_then(|value| value.as_bool()).unwrap_or(field.value);
        let (id, change) = (field.id.clone(), field.change.clone());
        let check = Checkbox::new(SharedString::from(format!("ext-check-{id}")))
            .text_size(text(12.5))
            .checked(on)
            .disabled(field.disabled)
            .label(field.label.clone())
            .accessibility_label(name_of(Some(&field.label), &id))
            .on_change(cx.listener(move |this, on: &bool, _, cx| this.choose(&id, (*on).into(), change.as_ref(), cx)));
        // As high as an input beside it.
        labelled(None, &field.id, div().flex().items_center().min_h(px(24.)).child(check), cx)
    }

    fn buttons(&self, form: &Form, cx: &App) -> Option<Div> {
        let buttons = form.buttons.iter().enumerate().map(|(at, button)| {
            let place = format!("button:{at}");
            let busy = self.part.runs(&place, cx);
            let (part, invoke) = (self.part.clone(), button.invoke.clone());
            let selector = format!("ext-form-button-{at}");
            let element = Button::new(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .small()
                .label(button.label.clone())
                .when_some(button.icon.as_deref(), |d, name| d.icon(Icon::new(icon_by_name(Some(name)))))
                .loading(busy)
                .disabled(button.disabled || busy)
                .on_click(move |_, _, cx| part.run(&place, &invoke, cx));
            match (button.danger, button.primary) {
                (true, true) => element.danger(),
                (true, false) => element.danger().outline(),
                (false, true) => element.primary(),
                (false, false) => element.outline(),
            }
        });
        (!form.buttons.is_empty()).then(|| div().flex().flex_wrap().gap(px(8.)).children(buttons))
    }
}

/// All text fields, also those in rows.
fn texts(fields: &[Field]) -> Vec<&TextField> {
    fn inner(field: &Field) -> Vec<&TextField> {
        match field {
            Field::Text(one) => vec![one],
            Field::Row { fields } => texts(fields),
            _ => Vec::new(),
        }
    }
    fields.iter().flat_map(inner).collect()
}

fn label_of(choice: &Choice) -> &str {
    choice.label.as_deref().unwrap_or(&choice.value)
}

fn name_of(label: Option<&String>, id: &str) -> String {
    label.filter(|label| !label.is_empty()).map_or(id, |label| label).to_owned()
}

fn labelled(label: Option<&String>, id: &str, control: impl IntoElement, cx: &App) -> AnyElement {
    let selector = format!("ext-field-{id}");
    let label = label.filter(|label| !label.is_empty());
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .flex()
        .flex_col()
        .gap(px(4.))
        .min_w_0()
        .children(label.map(|label| div().text_size(text(11.5)).text_color(tokens(cx).muted).child(label.clone())))
        .child(control)
        .into_any_element()
}

impl Render for ExtForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = self.page.clone();
        let form = match self.part.body(&page) {
            Some(Body::Form(form)) => form,
            _ => return Empty.into_any_element(),
        };
        let (host, key) = (self.part.host.read(cx), &self.part.key);
        let in_tab = host.view_spec(&key.ext, &key.view).is_some_and(|spec| spec.place == Place::Tab);
        let content = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(12.))
            .w_full()
            .when(in_tab, |d| d.max_w(px(MAX_WIDTH)))
            .children(self.fields(&form.fields, false, &mut HashSet::new(), cx))
            .children(self.buttons(form, cx));
        div()
            .relative()
            .size_full()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .capture_action(cx.listener(Self::before_enter))
            .on_action(cx.listener(|this, _: &Submit, _, cx| this.submit(cx)))
            .child(div().id("ext-form").size_full().overflow_y_scroll().track_scroll(&self.scroll).child(content))
            .vertical_scrollbar(&self.scroll)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::prelude::v1::test;

    use serde_json::{Value, json};

    use super::*;
    use crate::{
        ext_host::tests::{FakeExtApi, shown_part},
        ext_view::{
            ExtView,
            tests::{bounds, click, open, open_page, send_again},
        },
    };

    type Opened<'a> = (Entity<ExtView>, Part, Rc<FakeExtApi>, &'a mut VisualTestContext);

    fn open_form(form: Value, cx: &mut TestAppContext) -> Opened<'_> {
        open_page(json!({ "body": form }), true, cx)
    }

    fn request(version: i32, url: &str) -> Value {
        json!({ "type": "form", "submit": { "command": "send", "args": version }, "fields": [
            { "type": "row", "fields": [
                { "type": "select", "id": "method", "label": "방식", "value": "GET", "small": true, "change": { "command": "changed" },
                  "options": [{ "value": "GET" }, { "value": "POST", "label": "보내기" }] },
                { "type": "text", "id": "url", "label": "주소", "value": url },
            ] },
            { "type": "text", "id": "body", "label": "본문", "multiline": true },
            { "type": "check", "id": "follow", "label": "따라가기", "change": { "command": "checked" } },
            { "type": "note", "text": "한 줄\n두 줄", "tone": "warn" },
            { "type": "slider", "id": "later" },
        ], "buttons": [
            { "label": "Save", "command": "save", "primary": true },
            { "label": "Clear", "command": "remove", "danger": true, "disabled": true },
        ] })
    }

    fn values(method: &str, url: &str, body: &str, follow: bool) -> Value {
        json!({ "method": method, "url": url, "body": body, "follow": follow })
    }

    fn enter(modifier: bool, cx: &mut VisualTestContext) {
        let keys = if !modifier { "enter" } else if cfg!(target_os = "macos") { "cmd-enter" } else { "ctrl-enter" };
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
    }

    #[gpui::test]
    fn typing_and_buttons_give_the_values(cx: &mut TestAppContext) {
        let (view, _, api, cx) = open_form(request(1, ""), cx);
        view.update_in(cx, |view, window, cx| view.focus(window, cx));
        cx.simulate_input("a.b");
        // On to the next field and back, also out of one of several lines.
        cx.simulate_keystrokes("tab");
        cx.simulate_input("x");
        cx.simulate_keystrokes("enter tab shift-tab");
        cx.simulate_input("y");
        click("ext-form-button-1", cx);
        click("ext-form-button-0", cx);
        click("ext-form-button-0", cx);
        assert_eq!(api.commands(), [("save".into(), Value::Null, values("GET", "a.b", "x\ny", false))]);
        // The small one keeps its width, the other takes the rest.
        let (small, rest) = (bounds("ext-field-method", cx), bounds("ext-field-url", cx));
        assert_eq!(small.size.width, px(SMALL_WIDTH));
        assert!(rest.left() > small.right() && rest.size.width > px(400.));
    }

    #[gpui::test]
    fn enter_submits_but_not_while_composing(cx: &mut TestAppContext) {
        let (view, part, api, cx) = open_form(request(1, ""), cx);
        let form = view.read_with(cx, |view, _| view.form_of("").unwrap());
        view.update_in(cx, |view, window, cx| view.focus(window, cx));
        let TextInput::Line(url) = form.read_with(cx, |form, _| form.texts["url"].input.clone()) else { panic!() };
        url.update_in(cx, |url, window, cx| url.replace_and_mark_text_in_range(None, "한", None, window, cx));
        cx.run_until_parked();
        // The host knows what is on the screen, so a page sent now leaves the syllable alone.
        assert_eq!(part.host.read_with(cx, |host, _| host.value(&part.key, "url").cloned()), Some(json!("한")));
        send_again(&part, &api, json!({ "body": request(1, "") }), cx);
        assert!(url.read_with(cx, |url, _| url.is_composing()));
        enter(false, cx);
        enter(true, cx);
        assert!(api.commands().is_empty());

        url.update_in(cx, |url, window, cx| url.replace_text_in_range(None, "한", window, cx));
        enter(false, cx);
        assert_eq!(api.commands(), [("send".into(), json!(1), values("GET", "한", "", false))]);
    }

    #[gpui::test]
    fn cmd_enter_submits_once_from_anywhere(cx: &mut TestAppContext) {
        let (_, _, api, cx) = open_form(request(1, "u"), cx);
        click("ext-field-body", cx);
        cx.simulate_input("a");
        enter(false, cx);
        assert!(api.commands().is_empty());
        enter(true, cx);
        assert_eq!(api.commands(), [("send".into(), json!(1), values("GET", "u", "a\n", false))]);
        api.resolve_call(1, Ok(Value::Null));
        cx.run_until_parked();
        cx.simulate_keystrokes("tab");
        enter(true, cx);
        assert_eq!(api.commands().len(), 2);
    }

    #[gpui::test]
    fn a_page_sent_again_keeps_what_was_typed_until_its_version_changes(cx: &mut TestAppContext) {
        let (view, part, api, cx) = open_form(request(1, "sent"), cx);
        view.update_in(cx, |view, window, cx| view.focus(window, cx));
        cx.simulate_input("!");
        cx.simulate_keystrokes("left");
        send_again(&part, &api, json!({ "body": request(1, "sent") }), cx);
        cx.simulate_input("?");
        let shown = |cx: &mut VisualTestContext| {
            let form = view.read_with(cx, |view, _| view.form_of("").unwrap());
            let shown = form.read_with(cx, |form, cx| form.texts["url"].input.text(cx).to_string());
            assert_eq!(part.host.read_with(cx, |host, _| host.value(&part.key, "url").cloned()), Some(json!(shown)));
            shown
        };
        assert_eq!(shown(cx), "sent?!");
        send_again(&part, &api, json!({ "version": 2, "body": request(1, "sent") }), cx);
        assert_eq!(shown(cx), "sent");
    }

    #[gpui::test]
    fn select_and_check_run_their_change_with_the_new_value(cx: &mut TestAppContext) {
        let (_, _, api, cx) = open_form(request(1, ""), cx);
        let select = bounds("ext-field-method", cx);
        let select = point(select.center().x, select.bottom() - px(8.));
        let pick = |keys: &str, cx: &mut VisualTestContext| {
            cx.simulate_click(select, Modifiers::default());
            cx.run_until_parked();
            cx.simulate_keystrokes(keys);
            cx.run_until_parked();
        };
        pick("down down enter", cx);
        let check = bounds("ext-field-follow", cx);
        let check = point(check.left() + px(8.), check.center().y);
        cx.simulate_click(check, Modifiers::default());
        cx.run_until_parked();
        let changed = |on: bool| ("checked".into(), Value::Null, values("POST", "", "", on));
        assert_eq!(api.commands(), [("changed".into(), Value::Null, values("POST", "", "", false)), changed(true)]);

        // Changed twice more while the command runs: once more when it ended, with the last value.
        for _ in 0..3 {
            cx.simulate_click(check, Modifiers::default());
            cx.run_until_parked();
        }
        assert_eq!(api.commands().len(), 2);
        api.resolve_call(2, Ok(Value::Null));
        cx.run_until_parked();
        assert_eq!(api.commands()[2..], [changed(false)]);
    }

    #[gpui::test]
    fn what_is_too_long_is_cut_where_it_was_typed(cx: &mut TestAppContext) {
        let full = "가".repeat(MAX_TEXT - 1);
        let (view, part, _, cx) = open_form(request(1, &full), cx);
        view.update_in(cx, |view, window, cx| view.focus(window, cx));
        cx.simulate_keystrokes("home");
        cx.simulate_input("abc");
        let value = part.host.read_with(cx, |host, _| host.value(&part.key, "url").cloned());
        assert_eq!(value, Some(json!(format!("a{full}"))));
        assert_eq!(surplus("a😀bc", 6, 2), Some(1..4));
        assert_eq!(surplus("abc", 1, 1), Some(1..3));
        assert_eq!(surplus("abc", 3, 3), None);
    }

    #[gpui::test]
    fn a_password_and_doubled_ids(cx: &mut TestAppContext) {
        let fields = json!([
            { "type": "text", "id": "key", "label": "Password", "password": true, "multiline": true, "value": "a\tb" },
            { "type": "text", "id": "key", "value": "second" },
            { "type": "text", "value": "no id" },
        ]);
        let (part, page, _) = shown_part(json!({ "body": { "type": "form", "fields": fields } }), "", cx);
        let made = part.clone();
        let (form, cx) = open(cx, move |window, cx| ExtForm::new(made, page, window, cx));
        form.read_with(cx, |form, cx| {
            assert_eq!(form.texts.len(), 1);
            let TextInput::Line(state) = &form.texts["key"].input else { panic!() };
            assert!(state.read(cx).presentation().is_masked());
            assert_eq!(part.value("key", cx), Some(json!("ab")), "as it is in the input");
        });
    }
}
