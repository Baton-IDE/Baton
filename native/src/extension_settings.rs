//! The section "Settings" on the page of an extension: what it lists under `contributes.settings`. The host keeps and
//! saves the values.

use std::time::Duration;

use baton_ext::settings::{Kind, SettingSpec};
use gpui::{prelude::*, *};
use gpui_component::{
    Colorize as _, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState},
    input::{Escape, Input, InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
    switch::Switch,
};
use serde_json::Value;

use crate::{
    ext_host::ExtHost,
    extension_page::section,
    settings,
    theme::{MONO_FONT, text, tokens},
};

/// How long after the last key a text is saved.
pub const TYPING_PAUSE: Duration = Duration::from_millis(500);
/// Narrower, and the control goes below the words.
const WORDS_MIN: f32 = 200.;
const NUMBER_WIDTH: f32 = 96.;
const COLOR_WIDTH: f32 = 104.;
const TEXT_WIDTH: f32 = 240.;

pub struct ExtSettings {
    host: Entity<ExtHost>,
    ext: String,
    rows: Vec<Row>,
    _host: Subscription,
    _closed: Subscription,
}

struct Row {
    spec: SettingSpec,
    /// What the host said last.
    shown: Value,
    field: Option<Field>,
    picker: Option<(Entity<ColorPickerState>, Subscription)>,
    /// Why what was typed isn't saved.
    error: Option<String>,
}

/// The input of a number, a text or a color.
struct Field {
    input: Entity<InputState>,
    /// The text that stands for the value the host has. With another one there is something to save.
    known: SharedString,
    /// The text that was there last. Enter can be told as a change that changes nothing.
    last: SharedString,
    later: Option<Task<()>>,
    _events: Subscription,
}

impl Row {
    /// What was typed and isn't saved yet: a value, or nothing if it isn't one for this setting.
    fn typed(&self, cx: &App) -> Option<Option<Value>> {
        let field = self.field.as_ref()?;
        let typed = field.input.read(cx).value();
        if typed == field.known {
            return None;
        }
        let value: Value = match self.spec.kind {
            Kind::Number { .. } => typed.trim().parse::<f64>().map_or(Value::Null, Value::from),
            Kind::Color { .. } => format!("#{}", typed.trim().trim_start_matches('#')).into(),
            _ => typed.as_str().into(),
        };
        Some(self.spec.accept(&value))
    }

    /// Shows `value`, instead of what is in the field.
    fn show(&mut self, value: Value, window: &mut Window, cx: &mut App) {
        if let Some(field) = &mut self.field {
            let words = text_of(&value);
            field.later = None;
            field.input.update(cx, |input, cx| {
                if input.value() != words {
                    input.set_value(words, window, cx);
                }
            });
            // An input of one line leaves out line breaks, for example.
            field.known = field.input.read(cx).value();
            field.last = field.known.clone();
        }
        self.error = None;
        self.shown = value;
        self.show_in_picker(window, cx);
    }

    /// Only another color: going from hex and back would lose the hue of a gray one while it is dragged.
    fn show_in_picker(&self, window: &mut Window, cx: &mut App) {
        let (Some((picker, _)), Some(color)) = (&self.picker, self.shown.as_str().and_then(|hex| Hsla::parse_hex(hex).ok())) else {
            return;
        };
        if picker.read(cx).value().is_none_or(|now| hex(now, true) != hex(color, true)) {
            picker.update(cx, |picker, cx| picker.set_value(color, window, cx));
        }
    }

    fn is_typing(&self, window: &Window, cx: &App) -> bool {
        let focused = |field: &Field| field.input.read(cx).focus_handle(cx).is_focused(window);
        self.field.as_ref().is_some_and(focused) && self.typed(cx).is_some()
    }

    fn is(&self, value: &Value) -> bool {
        match (&self.spec.kind, self.shown.as_str(), value.as_str()) {
            (Kind::Color { .. }, Some(one), Some(other)) => one.eq_ignore_ascii_case(other),
            _ => self.shown == *value,
        }
    }
}

impl ExtSettings {
    pub fn new(host: Entity<ExtHost>, ext: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            _host: cx.observe_in(&host, window, |this, _, window, cx| this.sync(window, cx)),
            _closed: cx.on_release(|this, cx| this.save_typed(cx)),
            host,
            ext,
            rows: Vec::new(),
        };
        this.sync(window, cx);
        // Made while the page is drawn, which is no time to change the host.
        let (host, ext) = (this.host.clone(), this.ext.clone());
        cx.defer(move |cx| host.update(cx, |host, cx| host.load_settings(&ext, cx)));
        this
    }

    pub fn ext(&self) -> &str {
        &self.ext
    }

    /// Takes over what the host says now. What is being typed stays.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        let host = self.host.read(cx);
        let known = |spec: &SettingSpec| Some((spec.clone(), host.setting(&self.ext, &spec.id)?.clone()));
        let settings: Vec<_> = host.setting_specs(&self.ext).iter().filter_map(known).collect();
        let mut last = std::mem::take(&mut self.rows);
        for (spec, value) in settings {
            let kept = last.iter().position(|row| row.spec.id == spec.id && row.spec.kind == spec.kind).map(|at| last.swap_remove(at));
            let row = match kept {
                Some(mut row) => {
                    row.spec = spec;
                    if row.shown != value {
                        if row.is_typing(window, cx) {
                            row.shown = value;
                            row.show_in_picker(window, cx);
                        } else {
                            row.show(value, window, cx);
                        }
                    }
                    row
                }
                None => Self::row(spec, value, window, cx),
            };
            self.rows.push(row);
        }
    }

    fn row(spec: SettingSpec, value: Value, window: &mut Window, cx: &mut Context<Self>) -> Row {
        let field = matches!(spec.kind, Kind::Number { .. } | Kind::String { .. } | Kind::Color { .. }).then(|| {
            let placeholder = match &spec.kind {
                Kind::String { placeholder: Some(words), .. } => baton_i18n::data_text("extension", words).to_owned(),
                _ => String::new(),
            };
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            let id = spec.id.clone();
            let events = cx.subscribe_in(&input, window, move |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => this.changed(&id, window, cx),
                InputEvent::PressEnter { .. } | InputEvent::Blur => this.save(&id, true, window, cx),
                InputEvent::Focus => {}
            });
            Field { input, known: SharedString::default(), last: SharedString::default(), later: None, _events: events }
        });
        let picker = matches!(spec.kind, Kind::Color { .. }).then(|| {
            let picker = cx.new(|cx| ColorPickerState::new(window, cx));
            let id = spec.id.clone();
            let events = cx.subscribe_in(&picker, window, move |this, _, event, window, cx| {
                if let ColorPickerEvent::Change(Some(color)) = event {
                    this.pick(&id, *color, window, cx);
                }
            });
            (picker, events)
        });
        let mut row = Row { spec, shown: Value::Null, field, picker, error: None };
        row.show(value, window, cx);
        row
    }

    fn row_mut(&mut self, id: &str) -> Option<&mut Row> {
        self.rows.iter_mut().find(|row| row.spec.id == id)
    }

    fn set(&self, id: &str, value: Option<Value>, cx: &mut App) {
        self.host.update(cx, |host, cx| host.set_setting(&self.ext, id, value, cx));
    }

    /// The text of a field is another one.
    fn changed(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.row_mut(id) else { return };
        let Some(field) = &mut row.field else { return };
        let typed = field.input.read(cx).value();
        if std::mem::replace(&mut field.last, typed.clone()) == typed {
            return;
        }
        row.error = None;
        cx.notify();
        match row.spec.kind {
            Kind::Color { .. } => self.save(id, false, window, cx),
            Kind::String { .. } => {
                let same = id.to_owned();
                let later = cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor().timer(TYPING_PAUSE).await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        // The end of the syllable is a change again.
                        let field = this.row_mut(&same).and_then(|row| row.field.as_ref());
                        if field.is_some_and(|field| !field.input.read(cx).is_composing()) {
                            this.save(&same, false, window, cx);
                        }
                    });
                });
                if let Some(field) = self.row_mut(id).and_then(|row| row.field.as_mut()) {
                    field.later = Some(later);
                }
            }
            _ => {}
        }
    }

    /// Saves what was typed. `done`: the user is done with it, so that it is said if it can't be saved.
    fn save(&mut self, id: &str, done: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.row_mut(id) else { return };
        match row.typed(cx) {
            None => {}
            Some(None) => {
                if done || matches!(row.spec.kind, Kind::String { .. }) {
                    row.error = Some(reason(&row.spec));
                }
            }
            Some(Some(value)) => {
                let new = !row.is(&value);
                if done {
                    // As it is written, unless it is the same: a default can be in capitals.
                    let value = if new { value.clone() } else { row.shown.clone() };
                    row.show(value, window, cx);
                } else {
                    row.error = None;
                    if let Some(field) = &mut row.field {
                        field.known = field.input.read(cx).value();
                    }
                    if new {
                        row.shown = value.clone();
                        row.show_in_picker(window, cx);
                    }
                }
                if new {
                    self.set(id, Some(value), cx);
                }
            }
        }
        cx.notify();
    }

    /// The page is closed or shows another extension.
    fn save_typed(&mut self, cx: &mut App) {
        for row in &self.rows {
            if let Some(Some(value)) = row.typed(cx)
                && !row.is(&value)
            {
                self.set(&row.spec.id, Some(value), cx);
            }
        }
    }

    /// A color of the picker, also while it is dragged.
    fn pick(&mut self, id: &str, color: Hsla, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.row_mut(id) else { return };
        let Kind::Color { default } = &row.spec.kind else { return };
        let alpha = default.len() > 7;
        if !alpha && color.a < 1. {
            // The picker always has a slider for it.
            let Some((picker, _)) = &row.picker else { return };
            picker.update(cx, |picker, cx| picker.set_value(Hsla { a: 1., ..color }, window, cx));
        }
        let value = Value::from(hex(color, alpha));
        if !row.is(&value) {
            row.show(value.clone(), window, cx);
            self.set(id, Some(value), cx);
            cx.notify();
        }
    }

    fn reset(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.row_mut(id) else { return };
        let default = row.spec.default();
        row.show(default, window, cx);
        self.set(id, None, cx);
        cx.notify();
    }

    /// Escape takes back what was typed.
    fn escape(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.row_mut(id) else { return };
        // While composing it belongs to the input method.
        if row.field.as_ref().is_some_and(|field| field.input.read(cx).is_composing()) || row.typed(cx).is_none() {
            return;
        }
        let shown = row.shown.clone();
        row.show(shown, window, cx);
        cx.stop_propagation();
        cx.notify();
    }

    // ---- drawing ----

    fn draw(&self, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens(cx);
        let id = row.spec.id.clone();
        let title = SharedString::from(baton_i18n::data_text("extension", &row.spec.title).to_owned());
        let words = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(WORDS_MIN))
            .gap(px(2.))
            .child(div().text_size(text(13.)).child(title.clone()))
            .children(row.spec.description.as_deref().map(|words| {
                settings::note(baton_i18n::data_text("extension", words).to_owned(), cx).text_size(text(12.))
            }));
        let reset = (!row.is(&row.spec.default())).then(|| {
            let (name, reset) = (format!("setting-reset-{id}"), id.clone());
            let selector = name.clone();
            Button::new(SharedString::from(name))
                .debug_selector(move || selector.clone())
                .ghost()
                .xsmall()
                .icon(IconName::Undo2)
                .tooltip(t!("Reset to default"))
                .accessibility_label(t!("Reset “{title}” to default", title))
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    // The button goes away; the focus isn't to go with it.
                    if event.is_keyboard() {
                        window.focus_next(cx);
                    }
                    this.reset(&reset, window, cx);
                }))
        });
        let control = match &row.spec.kind {
            Kind::Boolean { .. } => {
                let id = id.clone();
                Switch::new(SharedString::from(format!("setting-switch-{id}")))
                    .checked(row.shown == Value::Bool(true))
                    .accessibility_label(title)
                    .on_click(cx.listener(move |this, on: &bool, _, cx| this.set(&id, Some((*on).into()), cx)))
                    .into_any_element()
            }
            Kind::Select { options, .. } => {
                let value = row.shown.as_str().unwrap_or_default().to_owned();
                let label = |label: &str| baton_i18n::data_text("extension", label).to_owned();
                let shown = options.iter().find(|one| one.value == value).map(|one| label(&one.label)).unwrap_or_default();
                let choices: Vec<_> = options.iter().map(|one| (one.value.clone(), label(&one.label))).collect();
                let (this, id) = (cx.entity().downgrade(), id.clone());
                Button::new(SharedString::from(format!("setting-select-{id}")))
                    .outline()
                    .small()
                    .max_w(px(TEXT_WIDTH))
                    .label(shown.clone())
                    .accessibility_label(format!("{title}: {shown}"))
                    .dropdown_caret(true)
                    .dropdown_menu(move |menu, _, _| {
                        let menu = choices.iter().fold(menu, |menu, (one, label)| {
                            let (this, id, picked) = (this.clone(), id.clone(), one.clone());
                            menu.item(PopupMenuItem::new(label.clone()).checked(*one == value).on_click(move |_, _, cx| {
                                let _ = this.update(cx, |this, cx| this.set(&id, Some(picked.clone().into()), cx));
                            }))
                        });
                        menu.scrollable(true).max_h(px(320.))
                    })
                    .into_any_element()
            }
            Kind::Number { .. } => self.field(row, NUMBER_WIDTH, title, cx).into_any_element(),
            Kind::String { .. } => self.field(row, TEXT_WIDTH, title, cx).into_any_element(),
            Kind::Color { .. } => {
                let picker = row.picker.as_ref().map(|(picker, _)| {
                    let selector = format!("setting-swatch-{id}");
                    let picker = ColorPicker::new(picker).small().accessibility_label(title.clone()).anchor(Anchor::TopRight);
                    div().debug_selector(move || selector.clone()).child(picker)
                });
                let field = self.field(row, COLOR_WIDTH, title, cx).font_family(MONO_FONT);
                div().flex().items_center().gap(px(6.)).children(picker).child(field).into_any_element()
            }
        };
        let (selector, name) = (format!("setting-{id}"), format!("setting-control-{id}"));
        let control = div().debug_selector(move || name.clone()).child(control);
        let error = row.error.clone().map(|error| {
            let selector = format!("setting-error-{id}");
            div().debug_selector(move || selector.clone()).w_full().text_size(text(12.)).text_color(t.danger).child(error)
        });
        settings::list_row(cx)
            .debug_selector(move || selector.clone())
            .flex_wrap()
            .child(words)
            .child(div().flex().flex_none().items_center().gap(px(6.)).children(reset).child(control))
            .children(error)
            .into_any_element()
    }

    fn field(&self, row: &Row, width: f32, title: SharedString, cx: &mut Context<Self>) -> Div {
        let id = row.spec.id.clone();
        div()
            .w(px(width))
            .capture_action(cx.listener(move |this, _: &Escape, window, cx| this.escape(&id, window, cx)))
            .children(row.field.as_ref().map(|field| Input::new(&field.input).small().aria_label(title)))
    }
}

/// The value as it is in a field.
fn text_of(value: &Value) -> String {
    value.as_str().map_or_else(|| value.to_string(), str::to_owned)
}

fn hex(color: Hsla, alpha: bool) -> String {
    let color = Rgba::from(color);
    let byte = |part: f32| (part.clamp(0., 1.) * 255.).round() as u8;
    let (r, g, b) = (byte(color.r), byte(color.g), byte(color.b));
    if alpha { format!("#{r:02x}{g:02x}{b:02x}{:02x}", byte(color.a)) } else { format!("#{r:02x}{g:02x}{b:02x}") }
}

/// Why something typed isn't a value.
fn reason(spec: &SettingSpec) -> String {
    match &spec.kind {
        Kind::Number { min: Some(min), max: Some(max), .. } => t!("Enter a number from {min} to {max}.", min, max),
        Kind::Number { min: Some(min), .. } => t!("Enter a number of at least {min}.", min),
        Kind::Number { max: Some(max), .. } => t!("Enter a number of at most {max}.", max),
        Kind::Number { .. } => t!("Enter a number.").to_owned(),
        Kind::Color { default } => t!("Enter a color such as {example}.", example = default),
        _ => t!("This text is too long.").to_owned(),
    }
}

impl Render for ExtSettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let error = self.host.read(cx).settings_error(&self.ext).map(|error| {
            let words = t!("Couldn't read the settings: {error}", error);
            div().text_size(text(12.5)).text_color(tokens(cx).danger).child(words)
        });
        let rows: Vec<_> = self.rows.iter().map(|row| self.draw(row, cx)).collect();
        section(t!("Settings"), cx).gap(px(0.)).debug_selector(|| "page-settings".into()).children(error).children(rows)
    }
}

#[cfg(test)]
#[path = "extension_settings_tests.rs"]
mod tests;
