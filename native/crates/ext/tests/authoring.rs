//! Keeps what authors are given true: the types against the engine and `page.rs`, and the starter example against
//! the real helper process.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use baton_ext::decorations::{self, DecoratedFile, Decoration};
use baton_ext::manifest::{Contributions, Place};
use baton_ext::page::{
    Align, Banner, Body, Button, CheckField, Choice, Code, Column, Complete, Direction, Field, Form, Invoke, OpenView, Page, Row,
    Section, SelectField, Split, Table, TableRow, Target, TextField, Tone,
};
use baton_ext::protocol::{Call, Folder, ToApp, ToHost};
use baton_ext::settings;
use baton_ext::template;
use serde_json::{Map, Value, json};

/// The helper process with one extension, and a stand-in for Baton that answers what it asks.
struct Host {
    child: Child,
    stdin: ChildStdin,
    messages: mpsc::Receiver<ToApp>,
    calls: u64,
    storage: HashMap<String, Value>,
    /// What the user types into the next input dialog.
    typed: Value,
    /// Requests other than for the storage, in order.
    asked: Vec<(String, Value)>,
}

impl Host {
    fn start(script: &str) -> Self {
        Self::start_with(script, Map::new())
    }

    fn start_with(script: &str, settings: Map<String, Value>) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_baton-ext-host"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("the helper starts");
        let (tx, messages) = mpsc::channel();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                let _ = tx.send(serde_json::from_str(&line).expect("a message"));
            }
        });
        let stdin = child.stdin.take().unwrap();
        let (storage, asked) = (HashMap::new(), Vec::new());
        let mut host = Self { child, stdin, messages, calls: 0, storage, typed: Value::Null, asked };
        let folder = Some(Folder { name: "my-app".into() });
        host.send(&ToHost::Start { ext: "one".into(), script: script.into(), folder, settings });
        assert_eq!(host.next(), ToApp::Started { ext: "one".into() });
        host
    }

    fn send(&mut self, message: &ToHost) {
        writeln!(self.stdin, "{}", serde_json::to_string(message).unwrap()).unwrap();
        self.stdin.flush().unwrap();
    }

    fn next(&self) -> ToApp {
        self.messages.recv_timeout(Duration::from_secs(10)).expect("a message in time")
    }

    fn call(&mut self, call: Call) -> Value {
        self.calls += 1;
        let call_id = self.calls;
        self.send(&ToHost::Call { id: call_id, ext: "one".into(), call });
        loop {
            match self.next() {
                ToApp::Reply { id, result } if id == call_id => return result.expect("the call succeeds"),
                ToApp::Request { id, method, params, .. } => {
                    let answer = self.answer(method, params);
                    self.send(&ToHost::Reply { id, result: Ok(answer) });
                }
                ToApp::Log { text, level, .. } => assert_eq!(level, baton_ext::protocol::Level::Info, "{text}"),
                other => panic!("unexpected: {other:?}"),
            }
        }
    }

    fn answer(&mut self, method: String, params: Value) -> Value {
        let key = || format!("{}/{}", params["scope"].as_str().unwrap(), params["key"].as_str().unwrap());
        match method.as_str() {
            "storage.get" => return self.storage.get(&key()).cloned().unwrap_or_default(),
            "storage.set" => {
                self.storage.insert(key(), params["value"].clone());
                return Value::Null;
            }
            _ => {}
        }
        let answer = match method.as_str() {
            "ui.input" => self.typed.clone(),
            "ui.confirm" => Value::Bool(true),
            _ => Value::Null,
        };
        self.asked.push((method, params));
        answer
    }

    fn view(&mut self, view: &str, key: &str, params: Value) -> Page {
        let page = self.call(Call::View { view: view.into(), key: key.into(), params });
        Page::read(page).expect("a page")
    }

    fn command(&mut self, invoke: &Invoke) {
        self.call(Call::Command { command: invoke.command.clone(), args: invoke.args.clone(), values: Default::default(), selections: Default::default(), edit: None });
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The members of each interface in the declarations: name, whether it is a function, and its type otherwise.
fn interfaces() -> BTreeMap<&'static str, Vec<(&'static str, bool, &'static str)>> {
    let mut all = BTreeMap::new();
    let mut current: Option<(&str, Vec<_>)> = None;
    let mut parents = Vec::new();
    for line in template::TYPES.lines() {
        if let Some(rest) = line.strip_prefix("interface ") {
            let (name, rest) = rest.split_once(' ').unwrap();
            if let Some(parent) = rest.strip_prefix("extends ") {
                parents.push((name, parent.trim_end_matches(" {")));
            }
            current = Some((name, Vec::new()));
        } else if line == "}" {
            all.extend(current.take());
        } else if let (Some((_, members)), Some(member)) = (&mut current, line.strip_prefix("  "))
            && member.starts_with(|c: char| c.is_ascii_alphabetic())
        {
            let member = member.strip_prefix("readonly ").unwrap_or(member);
            let end = member.find(|c: char| !c.is_ascii_alphanumeric()).unwrap();
            let (name, rest) = member.split_at(end);
            let kind = rest.trim_start_matches(['?', ':', ' ']).trim_end_matches(';');
            members.push((name, rest.starts_with(['(', '<']), kind));
        }
    }
    for (name, parent) in parents {
        let inherited: Vec<_> = all[parent].clone();
        all.get_mut(name).unwrap().extend(inherited);
    }
    all
}

fn declared_paths(path: &str, interface: &str, out: &mut BTreeSet<String>) {
    for &(name, function, kind) in &interfaces()[interface] {
        let path = format!("{path}.{name}");
        if interfaces().contains_key(kind) {
            declared_paths(&path, kind, out);
        } else {
            out.insert(if function { format!("{path}()") } else { path });
        }
    }
}

/// The members of each `declare class`: `URL.parse()` of the class itself, `URL#href` and `URL#toJSON()` of what it makes.
fn declared_classes(out: &mut BTreeSet<String>) {
    let mut class = None;
    for line in template::TYPES.lines() {
        if let Some(rest) = line.strip_prefix("declare class ") {
            let name = &rest[..rest.find(' ').unwrap()];
            out.insert(format!("{name}()"));
            class = Some(name);
        } else if line == "}" {
            class = None;
        } else if let (Some(class), Some(member)) = (class, line.strip_prefix("  "))
            && member.starts_with(|c: char| c.is_ascii_alphabetic())
            && !member.contains("constructor(")
        {
            let (readonly, member) = member.strip_prefix("readonly ").map_or(("", member), |rest| ("readonly ", rest));
            let (dot, member) = member.strip_prefix("static ").map_or(("#", member), |rest| (".", rest));
            let (name, rest) = member.split_at(member.find(|c: char| !c.is_ascii_alphanumeric()).unwrap());
            out.insert(format!("{readonly}{class}{dot}{name}{}", if rest.starts_with('(') { "()" } else { "" }));
        }
    }
}

#[test]
fn the_types_declare_just_what_scripts_are_given() {
    let mut declared = BTreeSet::new();
    declared_classes(&mut declared);
    for line in template::TYPES.lines() {
        if let Some(rest) = line.strip_prefix("declare function ") {
            declared.insert(format!("{}()", &rest[..rest.find(['(', '<']).unwrap()]));
        } else if let Some((name, kind)) = line.strip_prefix("declare const ").and_then(|rest| rest.split_once(": ")) {
            declared_paths(name, kind.trim_end_matches(';'), &mut declared);
        }
    }

    // The language's own globals can't be enumerated; what Baton adds can.
    let mut host = Host::start(
        r#"
        const paths = [];
        const walk = (path, value) => {
          if (typeof value === "function") {
            paths.push(path + "()");
            for (const key of Object.getOwnPropertyNames(value))
              if (!["length", "name", "prototype"].includes(key)) paths.push(`${path}.${key}()`);
            for (const [key, { get, set }] of Object.entries(Object.getOwnPropertyDescriptors(value.prototype ?? {})))
              if (key !== "constructor") paths.push(`${get && !set ? "readonly " : ""}${path}#${key}${get ? "" : "()"}`);
          }
          else if (value !== null && typeof value === "object")
            for (const key of Object.getOwnPropertyNames(value)) walk(`${path}.${key}`, value[key]);
          else paths.push(path);
        };
        // `performance` is only this engine's; it isn't promised to anyone.
        for (const name of Object.keys(globalThis)) if (name !== "performance") walk(name, globalThis[name]);
        baton.commands.on("paths", () => paths);
        "#,
    );
    let given = host.call(Call::Command { command: "paths".into(), args: Value::Null, values: Default::default(), selections: Default::default(), edit: None });
    let given: BTreeSet<String> = serde_json::from_value(given).unwrap();
    assert_eq!(declared, given);
    assert!(given.contains("baton.storage.workspace.get()") && given.contains("setTimeout()"));
    assert!(given.contains("URL.parse()") && given.contains("URL#href") && given.contains("readonly Response#ok"));
}

/// The names of a type's fields. Leaving one out doesn't compile.
macro_rules! fields {
    ($type:ty, $pattern:path { $($field:ident),* }) => {{
        #[allow(irrefutable_let_patterns, dead_code)]
        fn all(value: $type) {
            if let $pattern { $($field: _),* } = value {}
        }
        vec![$(stringify!($field)),*]
    }};
}

/// The values a member or a `type` in the declarations can have: `"a" | "b"`.
fn choices<T: serde::de::DeserializeOwned>(kind: &str) -> Vec<T> {
    kind.split(" | ").map(|value| serde_json::from_str(value).unwrap()).collect()
}

/// What a `type` in the declarations stands for, up to its `;`.
fn alias(name: &str) -> &'static str {
    let prefix = format!("type {name} = ");
    template::TYPES.lines().find_map(|line| line.strip_prefix(&prefix)).unwrap().trim_end_matches(';')
}

fn declared_member(interface: &str, member: &str) -> &'static str {
    interfaces()[interface].iter().find(|found| found.0 == member).unwrap().2
}

#[test]
fn the_types_have_the_fields_that_pages_are_read_with() {
    let list = fields!(Body, Body::List { rows, sections });
    let message = fields!(Body, Body::Message { text, tone, button });
    let loading = fields!(Body, Body::Loading { text });
    let markdown = fields!(Body, Body::Markdown { text });
    let form = fields!(Form, Form { fields, buttons, submit });
    let code = fields!(Code, Code { text, language, id, placeholder, submit, complete, wrap });
    let table = fields!(Table, Table { columns, rows, more, empty, edit });
    let split = fields!(Split, Split { direction, first, second, size });
    let text = fields!(TextField, TextField { id, label, value, placeholder, multiline, password, small, disabled });
    let select = fields!(SelectField, SelectField { id, label, value, options, change, small, disabled });
    let check = fields!(CheckField, CheckField { id, label, value, change, disabled });
    let note = fields!(Field, Field::Note { text, tone });
    let in_a_row = fields!(Field, Field::Row { fields });
    let row = fields!(Row, Row {
        id, title, subtitle, detail, icon, file, tone, tooltip, actions, menu, open, command, children, collapsed
    });
    let button = fields!(Button, Button { label, icon, invoke, danger, disabled, primary });
    let invoke = fields!(Invoke, Invoke { command, args });
    let tag = || vec!["type"];
    for (name, fields) in [
        ("Page", fields!(Page, Page { title, toolbar, banner, version, body })),
        ("Banner", fields!(Banner, Banner { text, tone, button })),
        ("ListBody", [tag(), list].concat()),
        ("MessageBody", [tag(), message].concat()),
        ("FormBody", [tag(), form].concat()),
        ("CodeBody", [tag(), code].concat()),
        ("CodeCompletion", fields!(Complete, Complete { id, triggers })),
        ("TableBody", [tag(), table].concat()),
        ("MarkdownBody", [tag(), markdown].concat()),
        ("LoadingBody", [tag(), loading].concat()),
        ("SplitBody", [tag(), split].concat()),
        ("TextField", [tag(), text].concat()),
        ("SelectField", [tag(), select].concat()),
        ("CheckField", [tag(), check].concat()),
        ("NoteField", [tag(), note].concat()),
        ("RowField", [tag(), in_a_row].concat()),
        ("Choice", fields!(Choice, Choice { value, label })),
        ("Column", fields!(Column, Column { title, width, align, editable, nullable })),
        ("CellEdit", fields!(baton_ext::protocol::CellEdit, baton_ext::protocol::CellEdit { row, column, value, old })),
        ("TableRow", fields!(TableRow, TableRow { id, cells, tone, menu, open, command })),
        ("Section", fields!(Section, Section { id, title, collapsed, rows })),
        ("Row", row),
        // `invoke` is flattened: its fields are written into the button.
        ("Button", button.into_iter().filter(|name| *name != "invoke").chain(invoke.clone()).collect()),
        ("Invoke", invoke),
        ("OpenFile", fields!(Target, Target::File { path, line })),
        ("OpenView", fields!(OpenView, OpenView { view, key, title, params })),
    ] {
        let declared: BTreeSet<_> = interfaces()[name].iter().map(|member| member.0).collect();
        assert_eq!(declared, BTreeSet::from_iter(fields), "{name}");
    }

    let tones: Vec<Tone> = choices(alias("Tone"));
    assert_eq!(tones, [Tone::Normal, Tone::Muted, Tone::Accent, Tone::Ok, Tone::Warn, Tone::Danger]);
    assert_eq!(choices::<Align>(declared_member("Column", "align")), [Align::Left, Align::Right]);
    assert_eq!(choices::<Direction>(declared_member("SplitBody", "direction")), [Direction::Down, Direction::Right]);
    assert_eq!(declared_member("RowField", "fields"), "Exclude<Field, RowField>[]");
}

/// Each declared body and field has the `type` that is read as it. A new kind doesn't compile until it has a name here.
#[test]
fn the_types_name_the_kinds_of_bodies_and_fields() {
    let body_name = |body: &Body| match body {
        Body::List { .. } => "ListBody",
        Body::Message { .. } => "MessageBody",
        Body::Loading { .. } => "LoadingBody",
        Body::Form(_) => "FormBody",
        Body::Code(_) => "CodeBody",
        Body::Table(_) => "TableBody",
        Body::Markdown { .. } => "MarkdownBody",
        Body::Split(_) => "SplitBody",
        Body::Unknown => "unknown",
    };
    let field_name = |field: &Field| match field {
        Field::Text(_) => "TextField",
        Field::Select(_) => "SelectField",
        Field::Check(_) => "CheckField",
        Field::Note { .. } => "NoteField",
        Field::Row { .. } => "RowField",
        Field::Unknown => "unknown",
    };
    // Has what any of them must have; the rest is ignored.
    let value = |name: &str| {
        let part = json!({ "type": "loading" });
        let kind: String = serde_json::from_str(declared_member(name, "type")).unwrap();
        json!({ "type": kind, "text": "", "first": part, "second": part, "fields": [] })
    };
    let bodies: Vec<_> = alias("Body").split(" | ").collect();
    for &name in &bodies {
        assert_eq!(body_name(&serde_json::from_value(value(name)).unwrap()), name);
    }
    assert_eq!(bodies.len(), 8);
    let fields: Vec<_> = alias("Field").split(" | ").collect();
    for &name in &fields {
        assert_eq!(field_name(&serde_json::from_value(value(name)).unwrap()), name);
    }
    assert_eq!(fields.len(), 5);
}

#[test]
fn a_new_extension_has_a_valid_manifest_whatever_its_name() {
    for name in ["메모", r#""따옴표" \ __ID__ "__NAME__" {}"#] {
        let files: HashMap<_, _> = template::files("my-notes", name).into_iter().collect();
        let manifest: Value = serde_json::from_str(&files["extension.json"]).unwrap();
        assert_eq!((&manifest["id"], &manifest["name"]), (&json!("my-notes"), &json!(name)));
        let found = Contributions::read(manifest["contributes"].as_object().unwrap()).unwrap().unwrap();
        assert!(files.contains_key(found.code.main.as_str()));
        assert_eq!(found.views[0].title, name);
        assert_eq!(found.views.iter().map(|view| view.place).collect::<Vec<_>>(), [Place::Side, Place::Tab]);
        assert!(files["README.md"].starts_with(&format!("# {name}\n")));
        assert_eq!(files["baton.d.ts"], template::TYPES);
    }
    let script = include_str!("../template/main.js");
    assert!(script.starts_with("// @ts-check\n") && script.lines().count() <= 120);
}

#[test]
fn the_example_does_what_it_shows() {
    let mut host = Host::start(include_str!("../template/main.js"));
    let rows = |page: Page| -> Vec<(String, Row)> {
        let Body::List { sections, .. } = page.body else { panic!("no list: {page:?}") };
        sections.into_iter().flat_map(|s| s.rows.into_iter().map(move |row| (s.id.clone(), row))).collect()
    };

    // Empty at first; the button adds a note, unless its dialog is cancelled.
    let Body::Message { button: Some(add), .. } = host.view("notes", "", Value::Null).body else { panic!() };
    host.command(&add.invoke);
    assert_eq!(host.asked.len(), 1);
    assert!(matches!(host.view("notes", "", Value::Null).body, Body::Message { .. }));
    host.typed = "우유 사기".into();
    host.command(&add.invoke);
    let asked: Vec<_> = host.asked.drain(..).map(|(method, _)| method).collect();
    assert_eq!(asked, ["ui.input", "ui.input", "views.refresh", "views.refresh", "ui.toast"]);
    assert_eq!(host.storage.keys().collect::<Vec<_>>(), ["workspace/notes"]);

    let notes = rows(host.view("notes", "", Value::Null));
    let [(section, row)] = notes.as_slice() else { panic!("{notes:?}") };
    assert_eq!((section.as_str(), row.title.as_str()), ("others", "우유 사기"));
    let Some(Target::View(open)) = &row.open else { panic!() };
    let [edit, pin, remove] = row.menu.as_slice() else { panic!("{row:?}") };
    assert_eq!(row.actions[0].invoke, pin.invoke);

    let tab = host.view(&open.view, &open.key, open.params.clone());
    assert_eq!(tab.title.as_deref(), Some("우유 사기"));
    assert_eq!(tab.toolbar[0].invoke, edit.invoke);

    host.command(&pin.invoke);
    host.typed = "두유 사기".into();
    host.command(&edit.invoke);
    let notes = rows(host.view("notes", "", Value::Null));
    assert_eq!((notes[0].0.as_str(), notes[0].1.title.as_str()), ("pinned", "두유 사기"));

    host.command(&remove.invoke);
    assert!(matches!(host.view("notes", "", Value::Null).body, Body::Message { .. }));
    let tab = host.view(&open.view, &open.key, open.params.clone());
    assert!(matches!(tab.body, Body::Message { .. }));
}

#[test]
fn indent_rainbow_colors_each_level_until_it_is_turned_off() {
    let manifest: Value = serde_json::from_str(include_str!("../examples/indent-rainbow/extension.json")).unwrap();
    let found = Contributions::read(manifest["contributes"].as_object().unwrap()).unwrap().unwrap();
    assert_eq!((found.decorations[0].id.as_str(), found.commands[0].id.as_str()), ("indent", "toggle"));
    assert!(found.code.permissions.editor_active && !found.code.permissions.files_read.is_empty());

    let mut settings = settings::resolve(&found.settings, &Map::new());
    let mut host = Host::start_with(include_str!("../examples/indent-rainbow/main.js"), settings.clone());
    let text = "\t\ta\n    b\n  \tc\n   d";
    let file = DecoratedFile { path: "a.txt".into(), language: None, text: text.into(), tab_size: 4, insert_spaces: false };
    let decorate = Call::Decorate { decorator: "indent".into(), file };
    let toggle = Invoke { command: "toggle".into(), args: Value::Null };

    let colored = host.call(decorate.clone());
    let places = |line: u64| -> Vec<_> {
        let of_line = colored.as_array().unwrap().iter().filter(|one| one["line"] == line);
        of_line.map(|one| (one["start"].as_u64().unwrap(), one["end"].as_u64().unwrap())).collect()
    };
    assert_eq!([places(1), places(2), places(3), places(4)], [vec![(0, 1), (1, 2)], vec![(0, 4)], vec![(0, 3)], vec![]]);
    // As the window reads it.
    let (read, more): (Vec<Decoration>, bool) = decorations::read(colored.clone(), text).unwrap();
    assert_eq!((read.len(), more), (4, false));
    assert!(read[0].light != read[1].light && read[0].dark != read[1].dark);
    assert_eq!((read[0].light, read[0].dark), (read[2].light, read[2].dark));

    for on in [false, true] {
        host.command(&toggle);
        assert_eq!(std::mem::take(&mut host.asked), [("settings.set".into(), json!({ "id": "on", "value": on }))]);
        settings.insert("on".into(), on.into());
        host.send(&ToHost::Event { ext: "one".into(), name: "settings.changed".into(), data: settings.clone().into() });
        assert_eq!(host.call(decorate.clone()), if on { colored.clone() } else { Value::Null });
    }
}
