//! What extensions paint behind the text of the files on screen (`code_view.rs` child module).

use baton_ext::decorations::{Decoration, MAX_TEXT, Style};

use super::*;
use crate::{
    ext_host::{Decorator, ExtHostEvent},
    theme::is_dark,
};

/// How long the text has to rest, and the least time between two questions about a file to the same decorator.
const DECORATE_DELAY: Duration = Duration::from_millis(100);

/// The part of a [`Buffer`] this file owns.
#[derive(Default)]
pub(super) struct Decorations {
    layers: Vec<Layer>,
    /// On screen in the open folder, and not too long.
    shown: bool,
    /// Nothing is asked while it runs. It asks when it ends.
    pause: Option<Task<()>>,
}

/// What one decorator paints.
struct Layer {
    ext: String,
    id: String,
    marks: RangeDecorationCollection,
    asked: Option<Asked>,
    asked_at: Option<Instant>,
    /// The run whose answer is awaited. That of another one never matters.
    awaited: Option<u64>,
    painted: Option<Painted>,
    task: Task<()>,
}

/// What an answer is good for: any difference is a reason to ask again.
#[derive(Clone, PartialEq)]
struct Asked {
    run: u64,
    folder: u64,
    refreshes: u64,
    edits: u64,
    path: String,
    indent: code_indent::Indent,
}

struct Painted {
    /// Places in the text after `edits` edits. The editor moves its own copy along with the later ones.
    found: Vec<Decoration>,
    edits: u64,
    dark: bool,
}

impl Layer {
    fn is(&self, one: &Decorator) -> bool {
        self.ext == one.ext && self.id == one.id
    }
}

impl Asked {
    fn now(one: &Decorator, buffer: &Buffer) -> Self {
        Self {
            run: one.run,
            folder: one.folder,
            refreshes: one.refreshes,
            edits: buffer.edits,
            path: buffer.path.clone(),
            indent: buffer.indent,
        }
    }

    /// Whether it is about the same text for the same run. A wish to be asked again doesn't make an answer wrong.
    fn fits(&self, now: &Self) -> bool {
        *self == Self { refreshes: self.refreshes, ..now.clone() }
    }
}

fn range_decorations(found: &[Decoration], dark: bool) -> Vec<RangeDecoration> {
    let one = |one: &Decoration| {
        let style = match one.style {
            Style::Fill => RangeDecorationStyle::Fill,
            Style::Frame => RangeDecorationStyle::Frame,
        };
        let color = if dark { one.dark } else { one.light };
        RangeDecoration::new(one.range.clone()).with_style(style).with_color(rgba(color.rgba).into())
    };
    found.iter().map(one).collect()
}

/// The editor paints in the order in which collections were made, so those of the bracket and the words are made
/// again to stay on top.
fn raise_marks(buffer: &mut Buffer, cx: &mut Context<CodeView>) {
    let Some(editor) = &buffer.editor else { return };
    let own = [
        (&mut buffer.bracket_marks, buffer.bracket_color.map(bracket_look)),
        (&mut buffer.word_marks, buffer.word_color.map(word_look)),
    ];
    for (marks, look) in own {
        let Some(old) = marks.take() else { continue };
        let ranges = old.get_ranges(cx);
        old.dispose(cx);
        let again = look.map_or_else(Vec::new, |(style, color)| {
            ranges.into_iter().map(|range| RangeDecoration::new(range).with_style(style).with_color(color)).collect()
        });
        *marks = Some(editor.update(cx, |editor, cx| editor.create_range_decorations_collection(again, cx)));
    }
}

impl CodeView {
    /// Lets extensions paint in the files. Without it, as in most tests, none does.
    pub fn set_ext_host(&mut self, host: Entity<ExtHost>, cx: &mut Context<Self>) {
        self._subscriptions.push(cx.subscribe(&host, |this, _, event, cx| {
            if let ExtHostEvent::DecorationsChanged = event {
                this.refresh_decorations(cx);
            }
        }));
        self.ext_host = Some(host);
        self.refresh_decorations(cx);
    }

    /// Follows which files are on screen and what paints in them, and asks for what isn't known yet.
    pub(super) fn refresh_decorations(&mut self, cx: &mut Context<Self>) {
        let Some(host) = self.ext_host.clone() else { return };
        if !host.read(cx).has_decorators() && self.buffers.iter().all(|buffer| buffer.decorations.layers.is_empty()) {
            return;
        }
        let docs = self.visible_docs(cx);
        let open = self.code.read(cx).folder().map(str::to_owned);
        let (mut any, mut newly) = (false, false);
        for buffer in &mut self.buffers {
            let short = buffer.editor.as_ref().is_some_and(|editor| editor.read(cx).text().len() <= MAX_TEXT);
            let shown = short && open.as_ref() == Some(&buffer.folder) && docs.iter().any(|(folder, doc)| buffer.is(folder, doc));
            any |= shown;
            let before = std::mem::replace(&mut buffer.decorations.shown, shown);
            newly |= shown && !before;
        }
        if any {
            host.update(cx, |host, cx| host.start_decorators(newly, cx));
        }
        for at in 0..self.buffers.len() {
            self.sync_decorations(at, &host, cx);
        }
    }

    fn sync_decorations(&mut self, at: usize, host: &Entity<ExtHost>, cx: &mut Context<Self>) {
        let buffer = &mut self.buffers[at];
        let Some(editor) = buffer.editor.clone() else { return };
        let text = editor.read(cx).text().clone();
        let mut wanted = host.read(cx).decorators(&buffer.folder);
        if text.len() > MAX_TEXT {
            wanted.clear();
        }
        buffer.decorations.layers.retain(|layer| {
            let kept = wanted.iter().any(|one| layer.is(one));
            if !kept {
                layer.marks.dispose(cx);
            }
            kept
        });
        if !buffer.decorations.shown || buffer.decorations.pause.is_some() {
            return;
        }
        wanted.retain(|one| one.runs);
        let new: Vec<&Decorator> = wanted.iter().filter(|one| !buffer.decorations.layers.iter().any(|layer| layer.is(one))).collect();
        if !new.is_empty() {
            for one in new {
                let marks = editor.update(cx, |editor, cx| editor.create_range_decorations_collection(Vec::new(), cx));
                buffer.decorations.layers.push(Layer {
                    ext: one.ext.clone(),
                    id: one.id.clone(),
                    marks,
                    asked: None,
                    asked_at: None,
                    awaited: None,
                    painted: None,
                    task: Task::ready(()),
                });
            }
            raise_marks(buffer, cx);
        }

        let now = cx.background_executor().now();
        let mut wait: Option<Duration> = None;
        for one in wanted {
            let asked = Asked::now(&one, buffer);
            let Some(layer) = buffer.decorations.layers.iter_mut().find(|layer| layer.is(&one)) else { continue };
            if layer.asked.as_ref() == Some(&asked) || layer.awaited == Some(one.run) {
                continue;
            }
            // Also keeps a script that always wants to be asked again from doing nothing else.
            let rest = layer.asked_at.map_or(Duration::ZERO, |at| DECORATE_DELAY.saturating_sub(now.saturating_duration_since(at)));
            if !rest.is_zero() {
                wait = wait.max(Some(rest));
                continue;
            }
            layer.asked = Some(asked);
            layer.asked_at = Some(now);
            layer.awaited = Some(one.run);
            let (id, path, indent, text) = (buffer.id, buffer.path.clone(), buffer.indent, text.clone());
            let asking = host.update(cx, |host, cx| host.decorate(&one, path, indent, text, cx));
            layer.task = cx.spawn(async move |this, cx| {
                let found = asking.await;
                let dark = cx.update(|cx| is_dark(cx));
                let (found, ranges) = cx
                    .background_spawn(async move {
                        let ranges = range_decorations(&found, dark);
                        (found, ranges)
                    })
                    .await;
                let _ = this.update(cx, |this, cx| this.paint(id, &one, found, ranges, dark, cx));
            });
        }
        if let Some(wait) = wait {
            let id = buffer.id;
            self.pause_decorations(id, wait, cx);
        }
    }

    /// Shows the answer of a decorator, unless it is about something else than what is there now.
    fn paint(&mut self, id: u64, one: &Decorator, found: Vec<Decoration>, ranges: Vec<RangeDecoration>, dark: bool, cx: &mut Context<Self>) {
        let Some(host) = &self.ext_host else { return };
        let Some(buffer) = self.buffers.iter_mut().find(|buffer| buffer.id == id) else { return };
        let current = host.read(cx).decorators(&buffer.folder).into_iter().find(|now| now.ext == one.ext && now.id == one.id);
        let now = current.map(|now| Asked::now(&now, buffer));
        let Some(layer) = buffer.decorations.layers.iter_mut().find(|layer| layer.is(one)) else { return };
        layer.awaited = None;
        if let (Some(asked), Some(now)) = (&layer.asked, now)
            && asked.fits(&now)
        {
            layer.painted = Some(Painted { found, edits: now.edits, dark });
            layer.marks.set(ranges, cx);
        }
        // The colors may have changed meanwhile, and so may what was asked about.
        self.recolor_decorations(cx);
        self.refresh_decorations(cx);
    }

    /// Waits until the text rests, once more with every edit.
    pub(super) fn decorate_later(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.ext_host.as_ref().is_some_and(|host| host.read(cx).has_decorators()) {
            self.pause_decorations(id, DECORATE_DELAY, cx);
        }
    }

    fn pause_decorations(&mut self, id: u64, time: Duration, cx: &mut Context<Self>) {
        let Some(buffer) = self.buffer(id) else { return };
        buffer.decorations.pause = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(time).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(buffer) = this.buffer(id) {
                    buffer.decorations.pause = None;
                }
                this.refresh_decorations(cx);
            });
        }));
    }

    /// Light or dark, as the window is now.
    pub(super) fn recolor_decorations(&mut self, cx: &mut Context<Self>) {
        let dark = is_dark(cx);
        for buffer in &mut self.buffers {
            for layer in &mut buffer.decorations.layers {
                // After an edit the places aren't right any more, but then the next answer brings the colors.
                let Some(painted) = layer.painted.as_mut().filter(|one| one.dark != dark && one.edits == buffer.edits) else { continue };
                painted.dark = dark;
                layer.marks.set(range_decorations(&painted.found, dark), cx);
            }
        }
    }
}

#[cfg(test)]
#[path = "code_view_decorations_tests.rs"]
mod tests;
