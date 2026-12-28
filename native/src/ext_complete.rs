//! Completions while the user types into a code of an extension's page (`Code::complete`): when the extension is
//! asked, and what of its answer the editor's menu shows.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use baton_bridge::lsp::types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse, CompletionTextEdit, CompletionTriggerKind,
    Documentation, MarkupContent, MarkupKind, Range as LspRange, TextEdit,
};
use baton_ext::{
    completions::{self, Completion, Kind},
    page::Complete,
};
use gpui::{App, AppContext as _, Result, Task, Window};
use gpui_component::input::{CompletionProvider, Rope, RopeExt as _};

use crate::{
    code_lsp::{MAX_ITEMS, short},
    ext_part::Part,
    fuzzy,
    lsp::Sent,
};

type Found = Rc<RefCell<Arc<Vec<Completion>>>>;

/// The word completions were asked for. Its answer stays good while only this word is edited.
struct Word {
    start: usize,
    /// The text and the cursor as they were then.
    text: Rope,
    cursor: usize,
    found: Found,
    done: Sent,
    _task: Task<()>,
}

/// What the last edit was.
#[derive(Clone, Copy, Default)]
enum Typed {
    #[default]
    Word,
    Trigger,
    Deleted,
}

/// Offers completions in one editor.
pub struct Completer {
    part: Part,
    /// Of the code.
    id: String,
    complete: Complete,
    typed: Cell<Typed>,
    word: RefCell<Option<Word>>,
}

impl Completer {
    pub fn new(part: Part, id: String, complete: Complete) -> Self {
        Self { part, id, complete, typed: Cell::default(), word: RefCell::default() }
    }

    /// The menu was closed or something chosen: deleting in the word doesn't bring it back.
    pub fn forget(&self) {
        self.word.take();
    }

    /// Whether the text differs from the one that was asked about only in the word that starts at `start`.
    fn goes_on(&self, text: &Rope, start: usize, cursor: usize) -> bool {
        self.word.borrow().as_ref().is_some_and(|word| {
            word.start == start
                && word.text.slice(..start) == text.slice(..start)
                && word.text.slice(word.cursor..) == text.slice(cursor..)
        })
    }

    fn ask(&self, text: &Rope, start: usize, cursor: usize, cx: &mut App) {
        let part = &self.part;
        let answer = part.host.update(cx, |host, cx| host.complete(&part.key, &self.id, &self.complete.id, text.clone(), cursor, cx));
        let (found, done) = (Found::default(), Sent::default());
        let (told, ended) = (found.clone(), done.clone());
        let task = cx.spawn(async move |_| {
            let answer = answer.await;
            told.replace(Arc::new(answer));
            ended.done();
        });
        *self.word.borrow_mut() = Some(Word { start, text: text.clone(), cursor, found, done, _task: task });
    }
}

impl CompletionProvider for Completer {
    fn completions(
        &self,
        text: &Rope,
        cursor: usize,
        context: CompletionContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<CompletionResponse>> {
        let nothing = || Task::ready(Ok(CompletionResponse::Array(Vec::new())));
        let by_hand = context.trigger_kind == CompletionTriggerKind::INVOKED;
        let typed = self.typed.take();
        let start = word_start(text, cursor);
        // Enter after a number would otherwise take something that has its digits.
        let number = text.chars_at(start).next().filter(|_| start < cursor).is_some_and(|c| c.is_ascii_digit());
        let fresh = by_hand || matches!(typed, Typed::Trigger);
        if number && !fresh {
            return nothing();
        }
        if fresh || !self.goes_on(text, start, cursor) {
            if !fresh && matches!(typed, Typed::Deleted) {
                return nothing();
            }
            self.ask(text, start, cursor, cx);
        }
        let Some((found, done)) = self.word.borrow().as_ref().map(|word| (word.found.clone(), word.done.clone())) else {
            return nothing();
        };
        let text = text.clone();
        cx.spawn(async move |cx| {
            done.await;
            let found = found.borrow().clone();
            Ok(CompletionResponse::Array(cx.background_spawn(async move { menu(&found, &text, start, cursor) }).await))
        })
    }

    fn is_completion_trigger(&self, offset: usize, typed: &str, _: &mut App) -> bool {
        let kind = if typed.is_empty() {
            Typed::Deleted
        } else if self.complete.triggers.iter().any(|trigger| trigger == typed) {
            Typed::Trigger
        } else {
            Typed::Word
        };
        self.typed.set(kind);
        match kind {
            Typed::Trigger => true,
            Typed::Word => completions::word_start(typed, typed.len()) == 0,
            Typed::Deleted => {
                let mut word = self.word.borrow_mut();
                // Out of the word: another one may start here.
                word.take_if(|word| offset <= word.start);
                word.is_some()
            }
        }
    }
}

/// [`completions::word_start`] without a copy of the whole text.
fn word_start(text: &Rope, cursor: usize) -> usize {
    let word = |c: &char| c.is_alphanumeric() || matches!(c, '_' | '$');
    cursor - text.chars_at(cursor).reversed().take_while(word).map(char::len_utf8).sum::<usize>()
}

/// The best of `found` for the word from `start` to `cursor`: first those that start with what was typed, then those
/// that have its letters. Among equals the extension's order stays.
fn menu(found: &[Completion], text: &Rope, start: usize, cursor: usize) -> Vec<CompletionItem> {
    let typed_from = |from: usize| text.slice(from..cursor).to_string();
    let word = typed_from(start);
    let mut last = (start, word.clone());
    let mut ranks: Vec<(u8, f64, usize, &Completion)> = Vec::new();
    for one in found {
        let from = one.replaces.start.min(cursor);
        if last.0 != from {
            last = (from, typed_from(from));
        }
        // Compared from the word on if the label doesn't have what is before it.
        let (typed, score) = match (fuzzy::score(&last.1, &one.label), fuzzy::score(&word, &one.label)) {
            (Some(all), _) => (&last.1, all.score),
            (None, Some(rest)) => (&word, rest.score),
            (None, None) => continue,
        };
        match one.label.get(..typed.len()) {
            Some(head) if head == typed => ranks.push((0, 0., from, one)),
            Some(head) if head.eq_ignore_ascii_case(typed) => ranks.push((1, 0., from, one)),
            _ => ranks.push((2, score, from, one)),
        }
    }
    ranks.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.total_cmp(&a.1)));
    ranks.truncate(MAX_ITEMS);
    ranks.into_iter().map(|(_, _, from, one)| item(one, text, from, cursor)).collect()
}

fn item(one: &Completion, text: &Rope, mut from: usize, cursor: usize) -> CompletionItem {
    let mut new_text = one.insert.clone();
    // The library would undo an edit that only inserts together with what was typed before it.
    if from == cursor
        && let Some(before) = text.chars_at(cursor).reversed().next().filter(|c| *c != '\n')
    {
        new_text.insert(0, before);
        from -= before.len_utf8();
    }
    let range = LspRange { start: text.offset_to_position(from), end: text.offset_to_position(cursor) };
    let info = one.info.as_deref().map(str::trim).filter(|info| !info.is_empty());
    let (kind, word) = match one.kind {
        Kind::Text => (CompletionItemKind::TEXT, ""),
        Kind::Keyword => (CompletionItemKind::KEYWORD, tc!("completion", "keyword")),
        Kind::Function => (CompletionItemKind::FUNCTION, tc!("completion", "function")),
        Kind::Variable => (CompletionItemKind::VARIABLE, tc!("completion", "variable")),
        Kind::Value => (CompletionItemKind::VALUE, tc!("completion", "value")),
        Kind::Type => (CompletionItemKind::CLASS, tc!("completion", "type")),
        Kind::Schema => (CompletionItemKind::MODULE, tc!("completion", "schema")),
        Kind::Table => (CompletionItemKind::STRUCT, tc!("completion", "table")),
        Kind::Column => (CompletionItemKind::FIELD, tc!("completion", "column")),
    };
    CompletionItem {
        label: short(&one.label, 80),
        kind: Some(kind),
        // The menu draws no icons for the kinds.
        detail: one.detail.as_deref().map(|detail| short(detail, 60)).or((!word.is_empty()).then(|| word.to_owned())),
        documentation: info
            .map(|info| Documentation::MarkupContent(MarkupContent { kind: MarkupKind::Markdown, value: info.to_owned() })),
        text_edit: Some(CompletionTextEdit::Edit(TextEdit { range, new_text })),
        ..CompletionItem::default()
    }
}

/// The characters of a label the menu paints. `query` is all that was typed since the menu opened.
pub fn highlight(query: &str, item: &CompletionItem) -> Vec<std::ops::Range<usize>> {
    let word = &query[completions::word_start(query, query.len())..];
    fuzzy::score(word, &item.label).map(|found| fuzzy::byte_ranges(&item.label, &found.indices)).unwrap_or_default()
}
