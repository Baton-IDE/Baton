//! What the views of an extension's page have in common: list, form, code, table and markdown are entities of their
//! own, one for each part of a split page. Each has `new(part, page, window, cx)`, `set_page(page, window, cx)` for when the
//! page was sent again, and `focus(window, cx)`.

use baton_ext::{
    page::{Body, Invoke, Page, Target},
    protocol::CellEdit,
};
use gpui::{App, Entity, Task};
use gpui_component::input::EditorState;
use serde_json::Value;

use crate::ext_host::{ExtHost, ExtHostEvent, PageKey};

/// Which part of which page a view shows, and what it can do there.
#[derive(Clone)]
pub struct Part {
    pub host: Entity<ExtHost>,
    pub key: PageKey,
    /// See [`Body::parts`]; empty when the page isn't split.
    pub path: String,
}

impl Part {
    pub fn body<'a>(&self, page: &'a Page) -> Option<&'a Body> {
        page.body.part(&self.path)
    }

    /// Runs a command with the values of the page's fields and what is selected in its codes. `place` is unique in the part, like `button:0`.
    pub fn run(&self, place: &str, invoke: &Invoke, cx: &mut App) {
        let place = self.place(place);
        self.host.update(cx, |host, cx| host.run_in_page(&self.key, &place, invoke, cx));
    }

    /// Runs a table cell edit command with the page's values, code selections and `edit`.
    pub fn run_edit(&self, invoke: &Invoke, edit: CellEdit, cx: &mut App) -> Task<Result<Value, String>> {
        self.host.update(cx, |host, cx| host.run_edit_in_page(&self.key, invoke, edit, cx))
    }

    /// Whether what was started at `place` still runs; it can't be started again meanwhile.
    pub fn runs(&self, place: &str, cx: &App) -> bool {
        self.host.read(cx).runs_in_page(&self.key, &self.place(place))
    }

    fn place(&self, place: &str) -> String {
        format!("{}:{place}", self.path)
    }

    /// Opens a file of the folder or a tab of the extension.
    pub fn open(&self, target: &Target, cx: &mut App) {
        let ext = &self.key.ext;
        self.host.update(cx, |host, cx| match target {
            Target::File { path, line } => host.open_workspace_file(ext, path.clone(), *line, cx),
            Target::View(open) => {
                if let Err(error) = host.open_own_view(ext, open.clone(), cx) {
                    let name = host.ext_name(ext).unwrap_or(ext);
                    let text = format!("{name}: {error}");
                    cx.emit(ExtHostEvent::Toast { ext: ext.to_owned(), text, tone: baton_ext::page::Tone::Danger });
                }
            }
        });
    }

    /// What is in a field now; the page only has what was sent for it.
    pub fn value(&self, id: &str, cx: &App) -> Option<Value> {
        self.host.read(cx).value(&self.key, id).cloned()
    }

    pub fn set_value(&self, id: &str, value: Value, cx: &mut App) {
        self.host.update(cx, |host, _| host.set_value(&self.key, id, value));
    }

    /// `editor` shows the code with this id: commands of the whole page are told what is selected in it.
    pub fn add_code(&self, id: &str, editor: &Entity<EditorState>, cx: &mut App) {
        self.host.update(cx, |host, _| host.add_code(&self.key, id, editor.downgrade()));
    }
}
