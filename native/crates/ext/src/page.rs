//! What a view of an extension shows, as data. Unknown fields are ignored and an unknown kind of body is
//! [`Body::Unknown`], so extensions for a newer Baton still show what this one knows.

use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};

pub const MAX_ROWS: usize = 20_000;
pub const MAX_TEXT: usize = 1_000;
pub const MAX_ACTIONS: usize = 3;
pub const MAX_MENU: usize = 30;
pub const MAX_TOOLBAR: usize = 6;
pub const MAX_DEPTH: usize = 16;
/// Characters of a code or of what is typed in one.
pub const MAX_CODE: usize = 1_000_000;
const MAX_TRIGGERS: usize = 20;
pub const MAX_MARKDOWN: usize = 200_000;
/// Characters of a text field; one of a single line has at most [`MAX_TEXT`] when it is sent.
pub const MAX_FIELD: usize = 100_000;
pub const MAX_FIELDS: usize = 100;
pub const MAX_OPTIONS: usize = 1_000;
pub const MAX_COLUMNS: usize = 100;
pub const MAX_BUTTONS: usize = 6;
/// Splits inside each other.
pub const MAX_SPLITS: usize = 3;

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Page {
    /// Instead of the tab's name; not used in the side bar.
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub toolbar: Vec<Button>,
    /// Above the body, e.g. why something failed.
    #[serde(default)]
    pub banner: Option<Banner>,
    /// What the user typed stays when the page is sent again, unless this is another value than before: then every
    /// field and code takes what was sent.
    #[serde(default)]
    pub version: Value,
    pub body: Body,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Body {
    /// Rows, or sections of rows, or both: first the rows without a section.
    List {
        #[serde(default)]
        rows: Vec<Row>,
        #[serde(default)]
        sections: Vec<Section>,
    },
    /// Nothing to show, and why; `button` offers a way on.
    Message {
        text: String,
        #[serde(default)]
        tone: Tone,
        #[serde(default)]
        button: Option<Button>,
    },
    Loading {
        #[serde(default)]
        text: Option<String>,
    },
    Form(Form),
    Code(Code),
    Table(Table),
    Markdown {
        text: String,
    },
    Split(Split),
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Banner {
    pub text: String,
    #[serde(default)]
    pub tone: Tone,
    #[serde(default)]
    pub button: Option<Button>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Form {
    #[serde(default)]
    pub fields: Vec<Field>,
    #[serde(default)]
    pub buttons: Vec<Button>,
    /// Enter in a field of one line, and Cmd/Ctrl+Enter anywhere.
    #[serde(default)]
    pub submit: Option<Invoke>,
}

/// The ids are unique in the page, together with those of codes: a command gets the values by them.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Field {
    Text(TextField),
    Select(SelectField),
    Check(CheckField),
    Note {
        text: String,
        #[serde(default)]
        tone: Tone,
    },
    /// Side by side as far as there is room. Not inside another row.
    Row { fields: Vec<Field> },
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct TextField {
    pub id: String,
    pub label: Option<String>,
    pub value: String,
    pub placeholder: Option<String>,
    pub multiline: bool,
    /// Shown as dots.
    pub password: bool,
    /// In a row: only as wide as a short word needs.
    pub small: bool,
    pub disabled: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct SelectField {
    pub id: String,
    pub label: Option<String>,
    /// The first option when it is none of them.
    pub value: String,
    pub options: Vec<Choice>,
    /// Runs once another one was chosen.
    pub change: Option<Invoke>,
    pub small: bool,
    pub disabled: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Choice {
    pub value: String,
    /// `value` when left out.
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct CheckField {
    pub id: String,
    pub label: String,
    pub value: bool,
    pub change: Option<Invoke>,
    pub disabled: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Code {
    pub text: String,
    /// By name (`rust`) or by a file's ending (`rs`).
    pub language: Option<String>,
    /// With it the text can be edited and a command gets it by this id.
    pub id: Option<String>,
    pub placeholder: Option<String>,
    /// Cmd/Ctrl+Enter.
    pub submit: Option<Invoke>,
    pub wrap: bool,
    /// What offers completions while it is edited.
    pub complete: Option<Complete>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Complete {
    /// The id given to `baton.views.complete`.
    pub id: String,
    /// Characters that ask for completions besides the start of a word, one each.
    pub triggers: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Table {
    pub columns: Vec<Column>,
    pub rows: Vec<TableRow>,
    /// Below the last row, to load more.
    pub more: Option<Button>,
    /// Instead of the rows when there are none.
    pub empty: Option<String>,
    /// Runs when the user changed a cell.
    pub edit: Option<Invoke>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Column {
    pub title: String,
    /// In pixels, before the user changes it.
    #[serde(default)]
    pub width: Option<f32>,
    #[serde(default)]
    pub align: Align,
    #[serde(default)]
    pub editable: bool,
    #[serde(default)]
    pub nullable: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Align {
    #[default]
    Left,
    Right,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct TableRow {
    /// Keeps the selection when the page is sent again.
    pub id: Option<String>,
    /// In the order of the columns; missing ones are empty.
    pub cells: Vec<Cell>,
    pub tone: Tone,
    pub menu: Vec<Button>,
    /// What a double click or Enter does.
    pub open: Option<Target>,
    pub command: Option<Invoke>,
}

/// Something else than these is shown as its JSON.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(from = "Value")]
pub enum Cell {
    Null,
    Bool(bool),
    Number(Number),
    Text(String),
    /// Text cut off at [`MAX_TEXT`]; shown and copied like [`Cell::Text`], not editable.
    Cut(String),
    /// An object or array shown as its JSON; shown and copied like [`Cell::Text`], not editable.
    Json(String),
}

impl Cell {
    /// Text of `Text`, `Cut` or `Json`.
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(text) | Self::Cut(text) | Self::Json(text) => Some(text),
            Self::Null | Self::Bool(_) | Self::Number(_) => None,
        }
    }
}

impl From<Value> for Cell {
    fn from(value: Value) -> Self {
        match value {
            Value::Null => Self::Null,
            Value::Bool(on) => Self::Bool(on),
            Value::Number(number) => Self::Number(number),
            Value::String(text) => Self::Text(text),
            other => Self::Json(other.to_string()),
        }
    }
}

impl Serialize for Cell {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Null => serializer.serialize_unit(),
            Self::Bool(on) => serializer.serialize_bool(*on),
            Self::Number(number) => number.serialize(serializer),
            Self::Text(text) | Self::Cut(text) | Self::Json(text) => serializer.serialize_str(text),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Split {
    #[serde(default)]
    pub direction: Direction,
    pub first: Box<Body>,
    pub second: Box<Body>,
    /// The first one's part of the room before the user moves the divider.
    #[serde(default = "half")]
    pub size: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Direction {
    /// The second one below the first.
    #[default]
    Down,
    Right,
}

fn half() -> f32 {
    0.5
}

/// Something the user can change, with the value that was sent for it.
#[derive(Clone, Debug, PartialEq)]
pub struct Input<'a> {
    pub id: &'a str,
    pub value: Value,
    /// Of a select: the values it can have.
    pub options: Option<&'a [Choice]>,
}

impl Input<'_> {
    /// Whether the user's `value` fits what is there now.
    pub fn accepts(&self, value: &Value) -> bool {
        match self.options {
            Some(options) => options.iter().any(|one| value.as_str() == Some(&one.value)),
            None => std::mem::discriminant(value) == std::mem::discriminant(&self.value),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Section {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub collapsed: bool,
    #[serde(default)]
    pub rows: Vec<Row>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Row {
    /// Unique in the page: keeps the selection and what is open when the page is sent again.
    pub id: String,
    pub title: String,
    /// Muted, after the title.
    pub subtitle: Option<String>,
    /// Muted, at the right end.
    pub detail: Option<String>,
    /// One of Baton's icon names.
    pub icon: Option<String>,
    /// A path in the folder: shown with that file's icon.
    pub file: Option<String>,
    pub tone: Tone,
    pub tooltip: Option<String>,
    /// Buttons that appear under the pointer.
    pub actions: Vec<Button>,
    /// What a right click offers.
    pub menu: Vec<Button>,
    /// What a click does. With `children` and none of the two, it opens and closes the row.
    pub open: Option<Target>,
    pub command: Option<Invoke>,
    pub children: Vec<Row>,
    /// Whether the children are hidden at first.
    pub collapsed: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Tone {
    #[default]
    Normal,
    Muted,
    Accent,
    Ok,
    Warn,
    Danger,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Button {
    pub label: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(flatten)]
    pub invoke: Invoke,
    #[serde(default)]
    pub danger: bool,
    #[serde(default)]
    pub disabled: bool,
    /// The main one of a form.
    #[serde(default)]
    pub primary: bool,
}

/// A command of the same extension.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Invoke {
    pub command: String,
    #[serde(default)]
    pub args: Value,
}

/// Something of Baton to show.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Target {
    /// A file of the open folder; `line` from 1.
    File {
        path: String,
        #[serde(default)]
        line: Option<u32>,
    },
    /// One of the extension's own tab views.
    View(OpenView),
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct OpenView {
    pub view: String,
    /// Tells several tabs of the view apart; the same key comes back to the same tab.
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub title: Option<String>,
    /// Given to the view's function.
    #[serde(default)]
    pub params: Value,
}

impl Page {
    /// Reads what a view's function returned and cuts what is too long. The error is for the extension's author.
    pub fn read(value: Value) -> Result<Self, String> {
        let mut page: Page = serde_json::from_value(value).map_err(|e| e.to_string())?;
        page.title = page.title.take().map(cut);
        page.toolbar.truncate(MAX_TOOLBAR);
        page.toolbar.iter_mut().for_each(cut_button);
        if let Some(banner) = &mut page.banner {
            clip(&mut banner.text, MAX_TEXT);
            banner.button.iter_mut().for_each(cut_button);
        }
        cut_body(&mut page.body, &mut MAX_ROWS.clone(), 0);
        Ok(page)
    }

    /// Everything the user can change. Of several with the same id the first counts.
    pub fn inputs(&self) -> Vec<Input<'_>> {
        fn fields<'a>(from: &'a [Field], found: &mut Vec<Input<'a>>) {
            for field in from {
                match field {
                    Field::Text(one) => found.push(Input { id: &one.id, value: one.value.clone().into(), options: None }),
                    Field::Select(one) => {
                        let known = one.options.iter().find(|choice| choice.value == one.value).or(one.options.first());
                        let value = known.map_or("", |choice| &choice.value).into();
                        found.push(Input { id: &one.id, value, options: Some(&one.options) });
                    }
                    Field::Check(one) => found.push(Input { id: &one.id, value: one.value.into(), options: None }),
                    Field::Row { fields: inner } => fields(inner, found),
                    Field::Note { .. } | Field::Unknown => {}
                }
            }
        }
        let mut found = Vec::new();
        for (_, body) in self.body.parts() {
            match body {
                Body::Form(form) => fields(&form.fields, &mut found),
                Body::Code(Code { id: Some(id), text, .. }) => {
                    found.push(Input { id, value: text.clone().into(), options: None });
                }
                _ => {}
            }
        }
        let mut seen = std::collections::HashSet::new();
        found.retain(|input| !input.id.is_empty() && seen.insert(input.id));
        found
    }
}

impl Body {
    /// All that aren't splits, with their paths: a `0` for each first and a `1` for each second part on the way.
    pub fn parts(&self) -> Vec<(String, &Body)> {
        fn walk<'a>(body: &'a Body, path: String, found: &mut Vec<(String, &'a Body)>) {
            if let Body::Split(split) = body {
                walk(&split.first, format!("{path}0"), found);
                walk(&split.second, format!("{path}1"), found);
            } else {
                found.push((path, body));
            }
        }
        let mut found = Vec::new();
        walk(self, String::new(), &mut found);
        found
    }

    pub fn part(&self, path: &str) -> Option<&Body> {
        path.chars().try_fold(self, |body, step| match body {
            Body::Split(split) => Some(if step == '0' { &*split.first } else { &*split.second }),
            _ => None,
        })
    }
}

fn cut_body(body: &mut Body, left: &mut usize, splits: usize) {
    match body {
        Body::List { rows, sections } => {
            cut_rows(rows, left, 0);
            for section in sections {
                section.title = cut(std::mem::take(&mut section.title));
                cut_rows(&mut section.rows, left, 0);
            }
        }
        Body::Message { text, button, .. } => {
            *text = cut(std::mem::take(text));
            button.iter_mut().for_each(cut_button);
        }
        Body::Loading { text } => *text = text.take().map(cut),
        Body::Form(form) => {
            cut_fields(&mut form.fields, &mut MAX_FIELDS.clone(), false);
            form.buttons.truncate(MAX_BUTTONS);
            form.buttons.iter_mut().for_each(cut_button);
        }
        Body::Code(code) => {
            clip(&mut code.text, MAX_CODE);
            code.placeholder = code.placeholder.take().map(cut);
            code.id.take_if(|id| id.is_empty());
            if let Some(complete) = &mut code.complete {
                complete.triggers.retain(|text| text.chars().count() == 1);
                complete.triggers.truncate(MAX_TRIGGERS);
            }
            code.complete.take_if(|complete| complete.id.is_empty() || code.id.is_none());
        }
        Body::Table(table) => {
            table.columns.truncate(MAX_COLUMNS);
            for column in &mut table.columns {
                column.title = cut(std::mem::take(&mut column.title));
                column.width = column.width.filter(|width| width.is_finite()).map(|width| width.clamp(40., 1_000.));
            }
            table.rows.truncate(*left);
            *left -= table.rows.len();
            for row in &mut table.rows {
                row.cells.truncate(table.columns.len());
                for cell in &mut row.cells {
                    match cell {
                        Cell::Text(text) => {
                            if clip(text, MAX_TEXT) {
                                *cell = Cell::Cut(std::mem::take(text));
                            }
                        }
                        Cell::Cut(text) | Cell::Json(text) => {
                            clip(text, MAX_TEXT);
                        }
                        Cell::Null | Cell::Bool(_) | Cell::Number(_) => {}
                    }
                }
                row.menu.truncate(MAX_MENU);
                row.menu.iter_mut().for_each(cut_button);
            }
            table.more.iter_mut().for_each(cut_button);
            table.empty = table.empty.take().map(cut);
        }
        Body::Markdown { text } => {
            clip(text, MAX_MARKDOWN);
        }
        Body::Split(split) if splits < MAX_SPLITS => {
            split.size = if split.size.is_finite() { split.size.clamp(0.1, 0.9) } else { half() };
            cut_body(&mut split.first, left, splits + 1);
            cut_body(&mut split.second, left, splits + 1);
        }
        Body::Split(_) => *body = Body::Unknown,
        Body::Unknown => {}
    }
}

fn cut_fields(fields: &mut Vec<Field>, left: &mut usize, in_row: bool) {
    fields.truncate(*left);
    *left -= fields.len();
    for field in fields {
        match field {
            Field::Text(one) => {
                clip(&mut one.value, MAX_FIELD);
                if !one.multiline {
                    one.value = cut(std::mem::take(&mut one.value));
                }
                one.label = one.label.take().map(cut);
                one.placeholder = one.placeholder.take().map(cut);
            }
            Field::Select(one) => {
                one.label = one.label.take().map(cut);
                one.options.truncate(MAX_OPTIONS);
                one.options.iter_mut().for_each(|choice| choice.label = choice.label.take().map(cut));
            }
            Field::Check(one) => one.label = cut(std::mem::take(&mut one.label)),
            Field::Note { text, .. } => {
                clip(text, MAX_TEXT);
            }
            Field::Row { fields } if !in_row => cut_fields(fields, left, true),
            Field::Row { .. } => *field = Field::Unknown,
            Field::Unknown => {}
        }
    }
}

fn cut_rows(rows: &mut Vec<Row>, left: &mut usize, depth: usize) {
    rows.truncate(*left);
    *left -= rows.len();
    for row in rows {
        row.title = cut(std::mem::take(&mut row.title));
        for text in [&mut row.subtitle, &mut row.detail, &mut row.tooltip] {
            *text = text.take().map(cut);
        }
        row.actions.truncate(MAX_ACTIONS);
        row.menu.truncate(MAX_MENU);
        row.actions.iter_mut().chain(&mut row.menu).for_each(cut_button);
        if depth + 1 < MAX_DEPTH {
            cut_rows(&mut row.children, left, depth + 1);
        } else {
            row.children.clear();
        }
    }
}

fn cut_button(button: &mut Button) {
    button.label = cut(std::mem::take(&mut button.label));
}

/// At most `max` characters, with their lines. Returns whether anything was cut off.
fn clip(text: &mut String, max: usize) -> bool {
    if text.len() > max && let Some((at, _)) = text.char_indices().nth(max) {
        text.truncate(at);
        return true;
    }
    false
}

/// One line of at most [`MAX_TEXT`] characters.
fn cut(text: String) -> String {
    if text.len() <= MAX_TEXT && !text.contains(['\n', '\r']) {
        return text;
    }
    text.chars().take(MAX_TEXT).map(|c| if matches!(c, '\n' | '\r') { ' ' } else { c }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_lists_messages_and_what_it_does_not_know() {
        let page = Page::read(json!({
            "toolbar": [{ "label": "새로고침", "icon": "refresh-cw", "command": "todos.refresh" }],
            "body": { "type": "list", "rows": [
                { "id": "1", "title": "할 일", "open": { "path": "src/a.rs", "line": 3 }, "tone": "warn", "later": 1 },
                { "id": "2", "title": "탭", "open": { "view": "one", "key": "2" }, "children": [{ "id": "3", "title": "아래" }] },
            ] },
        }))
        .unwrap();
        let Body::List { rows, .. } = page.body else { panic!() };
        assert_eq!(rows[0].open, Some(Target::File { path: "src/a.rs".into(), line: Some(3) }));
        assert!(matches!(&rows[1].open, Some(Target::View(open)) if open.key == "2" && open.params.is_null()));
        assert_eq!(page.toolbar[0].invoke.command, "todos.refresh");
        let unknown = Page::read(json!({ "body": { "type": "chart", "points": [1] } })).unwrap();
        assert_eq!(unknown.body, Body::Unknown);
        assert!(Page::read(json!({ "rows": [] })).is_err());
    }

    #[test]
    fn reads_forms_codes_tables_and_splits() {
        let page = Page::read(json!({
            "version": 2,
            "banner": { "text": "연결하지 못했어요.", "tone": "danger" },
            "body": { "type": "split", "size": 7, "first": { "type": "form", "submit": { "command": "send" }, "fields": [
                { "type": "row", "fields": [
                    { "type": "select", "id": "method", "value": "PUT", "small": true, "options": [{ "value": "GET" }, { "value": "POST" }] },
                    { "type": "text", "id": "url", "value": "a\nb" },
                    { "type": "row", "fields": [] },
                ] },
                { "type": "check", "id": "follow", "label": "따라가기", "value": true },
                { "type": "slider", "id": "later" },
                { "type": "text", "id": "url", "value": "second" },
            ] }, "second": { "type": "split", "direction": "right",
                "first": { "type": "code", "id": "sql", "text": "select 1", "language": "sql" },
                "second": { "type": "table", "columns": [{ "title": "a", "align": "right", "width": 5 }], "rows": [
                    { "cells": [1.5, "too many"] }, { "cells": [{ "x": [1] }] }, { "cells": [null] },
                ] },
            } },
        }))
        .unwrap();
        let paths: Vec<_> = page.body.parts().into_iter().map(|(path, _)| path).collect();
        assert_eq!(paths, ["0", "10", "11"]);
        assert!(page.body.part("110").is_none() && matches!(page.body.part("1"), Some(Body::Split(_))));
        let Body::Split(split) = &page.body else { panic!() };
        assert_eq!((split.direction, split.size), (Direction::Down, 0.9));

        let inputs = page.inputs();
        let values: Vec<_> = inputs.iter().map(|one| (one.id, one.value.clone())).collect();
        let expected = [("method", json!("GET")), ("url", json!("a b")), ("follow", json!(true)), ("sql", json!("select 1"))];
        assert_eq!(values, expected);
        assert!(inputs[0].accepts(&json!("POST")) && !inputs[0].accepts(&json!("PUT")));
        assert!(inputs[2].accepts(&json!(false)) && !inputs[2].accepts(&json!("x")));

        let Some(Body::Table(table)) = page.body.part("11") else { panic!() };
        assert_eq!((table.columns[0].width, table.columns[0].align), (Some(40.), Align::Right));
        let cells: Vec<_> = table.rows.iter().map(|row| row.cells.clone()).collect();
        assert_eq!(cells, [[json!(1.5).into()], [Cell::Json("{\"x\":[1]}".into())], [Cell::Null]]);

        let mut deep = json!({ "type": "message", "text": "x" });
        for _ in 0..=MAX_SPLITS {
            deep = json!({ "type": "split", "first": deep, "second": { "type": "loading" } });
        }
        let page = Page::read(json!({ "body": deep })).unwrap();
        assert_eq!(page.body.part("000"), Some(&Body::Unknown));
    }

    #[test]
    fn cuts_what_is_too_much() {
        let row = |n: usize| json!({ "id": n.to_string(), "title": "가\n".repeat(MAX_TEXT) });
        let rows: Vec<_> = (0..MAX_ROWS).map(row).collect();
        let more = json!([{ "id": "s", "title": "s", "rows": [row(1)] }]);
        let page = Page::read(json!({ "body": { "type": "list", "rows": rows, "sections": more } })).unwrap();
        let Body::List { rows, sections } = page.body else { panic!() };
        assert_eq!((rows.len(), sections[0].rows.len()), (MAX_ROWS, 0));
        assert_eq!(rows[0].title.chars().count(), MAX_TEXT);
        assert!(!rows[0].title.contains('\n'));
    }

    #[test]
    fn reads_editable_table_fields_and_marks_cut_and_json_cells() {
        let exact = "가".repeat(MAX_TEXT);
        let over = "가".repeat(MAX_TEXT + 5);
        let page = Page::read(json!({
            "body": {
                "type": "table",
                "edit": { "command": "cell.save", "args": { "table": "items" } },
                "columns": [
                    { "title": "Name", "editable": true },
                    { "title": "Note", "editable": true, "nullable": true },
                    { "title": "Raw" },
                ],
                "rows": [
                    { "id": "1", "cells": [exact, over, { "k": 1 }] },
                    { "id": "2", "cells": [[1, 2], null, true] },
                ],
            }
        }))
        .unwrap();
        let Body::Table(table) = page.body else { panic!() };
        assert_eq!(table.edit, Some(Invoke { command: "cell.save".into(), args: json!({ "table": "items" }) }));
        assert_eq!((table.columns[0].editable, table.columns[0].nullable), (true, false));
        assert_eq!((table.columns[1].editable, table.columns[1].nullable), (true, true));
        assert_eq!((table.columns[2].editable, table.columns[2].nullable), (false, false));

        assert_eq!(table.rows[0].cells[0], Cell::Text(exact.clone()));
        assert_eq!(table.rows[0].cells[1], Cell::Cut(exact));
        assert_eq!(table.rows[0].cells[2], Cell::Json("{\"k\":1}".into()));
        assert_eq!(table.rows[1].cells[0], Cell::Json("[1,2]".into()));
        assert_eq!(table.rows[1].cells[1], Cell::Null);
        assert_eq!(table.rows[1].cells[2], Cell::Bool(true));

        // Serialization preserves primitive JSON shapes for CellEdit.old.
        assert_eq!(serde_json::to_value(&Cell::Null).unwrap(), json!(null));
        assert_eq!(serde_json::to_value(Cell::Bool(true)).unwrap(), json!(true));
        assert_eq!(serde_json::to_value(Cell::Number(42.into())).unwrap(), json!(42));
        assert_eq!(serde_json::to_value(Cell::Text("hi".into())).unwrap(), json!("hi"));
    }
}
