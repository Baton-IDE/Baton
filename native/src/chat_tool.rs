//! A tool call: what it shows expanded, small labels, and its row in the chat and the panel's Activity tab.

use std::{rc::Rc, sync::Arc};

use baton_model::{ChatItem, PlanEntry, ToolCallContent, tool_input};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme as _, Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    spinner::Spinner,
    v_flex,
};
use gpui_kit_assets::IconName;

use crate::{chat_pane::OpenDiff, code::Doc, shell_menu::tip, theme::{text, tokens}};

/// `(lines, bytes)` shown at first and after each "Show more". One row isn't virtualised, so there is an end.
const LIMITS: [(usize, usize); 3] = [(60, 6_000), (600, 60_000), (2_000, 200_000)];
/// Unchanged lines shown around a change.
const CONTEXT: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mark {
    Same,
    Removed,
    Added,
}

/// Decoded inline image from a tool result (`Arc<gpui::Image>`).
#[derive(Clone, Debug)]
pub struct ToolImage(pub Arc<Image>);

impl PartialEq for ToolImage {
    fn eq(&self, other: &Self) -> bool {
        self.0.format() == other.0.format() && self.0.bytes() == other.0.bytes()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    /// The file a diff is of.
    Path(SharedString),
    /// What can't be shown, or a short description.
    Note(SharedString),
    /// A shell command shown above its output.
    Command(SharedString),
    Text(SharedString),
    /// Neighbouring lines of one kind, each with its sign. Runs of one diff follow each other.
    Lines(Mark, SharedString),
    /// A todo / plan list from `rawInput`.
    Plan(Vec<PlanEntry>),
    /// An inline image from tool output, or its short text fallback when it cannot be decoded.
    Image {
        image: Option<ToolImage>,
        label: SharedString,
    },
}

/// A file the call touched.
#[derive(Clone, Debug, PartialEq)]
pub struct Location {
    /// `path:line`, as the agent gave it.
    pub label: SharedString,
    /// The path inside the chat's folder, if it is in there.
    pub inside: Option<String>,
}

pub struct Details {
    pub locations: Vec<Location>,
    /// The call changed files, so the changes of those inside the folder can be shown.
    pub edit: bool,
    pub blocks: Vec<Block>,
    pub cut: bool,
}

/// An absolute path as a `/`-separated path below `root`, unless it is outside of it. Port of
/// `relativeToRoot` in `codeHelpers.ts`; `..` is refused rather than resolved.
pub fn relative_to(root: &str, path: &str) -> Option<String> {
    let normal = |path: &str| {
        let mut path = path.replace('\\', "/");
        while path.contains("//") {
            path = path.replace("//", "/");
        }
        // Drive letters don't differ by case.
        if path.as_bytes().get(1) == Some(&b':') {
            path[..1].make_ascii_lowercase();
        }
        path
    };
    let (root, path) = (normal(root), normal(path));
    if root.is_empty() {
        return None;
    }
    let root = root.trim_end_matches('/');
    let rest = path.strip_prefix(root)?.strip_prefix('/')?;
    let parts: Vec<&str> = rest.split('/').filter(|part| !part.is_empty() && *part != ".").collect();
    (!parts.is_empty() && !parts.contains(&"..")).then(|| parts.join("/"))
}

/// Some agents (dsh) report shell tools as kind "other"; they are recognised by name.
pub fn tool_icon(kind: &str, title: &str) -> IconName {
    const SHELLS: [&str; 9] = ["bash", "sh", "zsh", "shell", "pwsh", "powershell", "terminal", "exec", "run_command"];
    let icon = match kind {
        "read" => Some(IconName::FileText),
        "edit" => Some(IconName::FilePen),
        "delete" => Some(IconName::Trash),
        "move" | "switch_mode" => Some(IconName::ArrowLeftRight),
        "search" => Some(IconName::Search),
        "execute" => Some(IconName::Terminal),
        "think" => Some(IconName::Atom),
        "fetch" => Some(IconName::Globe),
        _ => None,
    };
    let first = title.split(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or_default();
    let shell = SHELLS.iter().any(|name| first.eq_ignore_ascii_case(name));
    icon.unwrap_or(if shell { IconName::Terminal } else { IconName::Wrench })
}

/// Whether "Show more" was pressed as often as it helps.
pub fn is_last_level(level: usize) -> bool {
    level + 1 >= LIMITS.len()
}

/// Shortens text to the limits, on a character boundary.
fn cap(text: &str, (lines, bytes): (usize, usize)) -> (&str, bool) {
    let by_lines = text.match_indices('\n').nth(lines.saturating_sub(1)).map_or(text.len(), |(at, _)| at);
    let end = text.floor_char_boundary(by_lines.min(bytes));
    (&text[..end], end < text.trim_end().len())
}

/// Changed lines with their common start and end cut off, like `DiffView` in `src/components/Messages.tsx`.
fn diff(old: &str, new: &str) -> Vec<(Mark, String)> {
    let a: Vec<&str> = if old.is_empty() { vec![] } else { old.split('\n').collect() };
    let b: Vec<&str> = new.split('\n').collect();
    let start = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let end = a[start..].iter().rev().zip(b[start..].iter().rev()).take_while(|(x, y)| x == y).count();
    let (end_a, end_b) = (a.len() - end, b.len() - end);
    let parts = [
        (Mark::Same, ' ', &a[start.saturating_sub(CONTEXT)..start]),
        (Mark::Removed, '-', &a[start..end_a]),
        (Mark::Added, '+', &b[start..end_b]),
        (Mark::Same, ' ', &b[end_b..(end_b + CONTEXT).min(b.len())]),
    ];
    let signed = |sign: char, lines: &[&str]| lines.iter().map(|l| format!("{sign} {l}")).collect::<Vec<_>>().join("\n");
    parts.into_iter().filter(|(.., lines)| !lines.is_empty()).map(|(mark, sign, lines)| (mark, signed(sign, lines))).collect()
}

pub fn has_details(item: &ChatItem) -> bool {
    matches!(item, ChatItem::Tool { content, raw_input, .. } if !content.is_empty() || raw_input.is_some())
}

fn decode_tool_image(mime_type: Option<&str>, data: Option<&str>) -> Option<ToolImage> {
    let mime = mime_type?.split(';').next()?.trim().to_ascii_lowercase();
    let format = match mime.as_str() {
        "image/png" => ImageFormat::Png,
        "image/jpeg" | "image/jpg" => ImageFormat::Jpeg,
        "image/webp" => ImageFormat::Webp,
        "image/gif" => ImageFormat::Gif,
        _ => return None,
    };
    let bytes = tool_input::decode_base64(data?)?;
    Some(ToolImage(Arc::new(Image::from_bytes(format, bytes))))
}

/// `level`: how often "Show more" was pressed. `root`: the folder the chat works in.
pub fn details(item: &ChatItem, level: usize, root: &str) -> Details {
    let limit = LIMITS[level.min(LIMITS.len() - 1)];
    let mut out = Details { locations: Vec::new(), edit: false, blocks: Vec::new(), cut: false };
    let ChatItem::Tool { tool_kind, status, content, locations, raw_input, .. } = item else { return out };
    out.edit = tool_kind == "edit" || content.iter().any(|part| matches!(part, ToolCallContent::Diff { .. }));
    out.locations = locations
        .iter()
        .map(|l| {
            let label = match l.line {
                Some(line) if line != 0 => format!("{}:{line}", l.path),
                _ => l.path.clone(),
            };
            Location { label: label.into(), inside: relative_to(root, &l.path) }
        })
        .collect();
    let mut capped = |text: &str| {
        let (text, cut) = cap(text, limit);
        out.cut |= cut;
        SharedString::from(text.to_owned())
    };
    let json = |value: &serde_json::Value| serde_json::to_string_pretty(value).unwrap_or_default();

    let mut handled_input = false;
    let todos = tool_input::todo_entries(raw_input.as_ref());
    if let Some(entries) = todos {
        out.blocks.push(Block::Plan(entries));
        handled_input = true;
        // On success the plan card already shows the full list and counts; keep error output on failure.
        if status != "failed" {
            return out;
        }
    } else if tool_kind == "execute"
        && let Some(shell) = tool_input::shell_input(raw_input.as_ref())
    {
        if let Some(desc) = shell.description {
            out.blocks.push(Block::Note(desc.into()));
        }
        if !shell.command.is_empty() {
            out.blocks.push(Block::Command(capped(&format!("$ {}", shell.command))));
        }
        handled_input = true;
    }

    for part in content {
        match part {
            ToolCallContent::Diff { path, old_text, new_text, .. } => {
                out.blocks.push(Block::Path(path.clone().into()));
                let changes = diff(old_text.as_deref().unwrap_or_default(), new_text);
                out.blocks.extend(changes.iter().map(|(mark, lines)| Block::Lines(*mark, capped(lines))));
            }
            ToolCallContent::Terminal { terminal_id, .. } => {
                out.blocks.push(Block::Note(t!("Terminal output ({terminal_id})", terminal_id).into()));
            }
            other if tool_input::tool_content_image(other).is_some() => {
                let info = tool_input::tool_content_image(other).unwrap();
                let label: SharedString = tool_input::image_label(info.mime_type, info.data).into();
                let image = decode_tool_image(info.mime_type, info.data);
                out.blocks.push(Block::Image { image, label });
            }
            other => {
                let text = other.as_text().map(str::to_owned).or_else(|| match other {
                    ToolCallContent::Content { content: Some(block), .. }
                        if block.block_type == "resource_link" =>
                    {
                        let name = block.extra.get("name").and_then(serde_json::Value::as_str);
                        let uri = block.extra.get("uri").and_then(serde_json::Value::as_str);
                        match (name, uri) {
                            (Some(n), Some(u)) => Some(format!("{n} ({u})")),
                            (Some(n), None) => Some(n.to_owned()),
                            (None, Some(u)) => Some(u.to_owned()),
                            (None, None) => None,
                        }
                    }
                    _ => None,
                });
                let text = text.unwrap_or_else(|| json(&serde_json::to_value(other).unwrap_or_default()));
                out.blocks.push(Block::Text(capped(&text)));
            }
        }
    }
    if let (true, false, Some(input)) = (content.is_empty(), handled_input, raw_input) {
        out.blocks.push(Block::Text(capped(&json(input))));
    }
    out
}

/// Renders a plan/todo entry list matching `ChatItem::Plan`.
pub fn render_plan_entries(entries: &[PlanEntry], cx: &App) -> Div {
    let t = tokens(cx);
    let entry = |e: &PlanEntry| {
        let checkbox = div().flex_none().size(px(12.)).rounded(px(4.)).border(px(1.5));
        let checkbox = match e.status.as_str() {
            "completed" => checkbox.border_color(t.ok).bg(t.ok),
            "in_progress" => checkbox.border_color(t.accent).bg(t.accent_soft),
            _ => checkbox.border_color(t.muted),
        };
        let label = div()
            .flex_1()
            .min_w_0()
            .when(e.status == "completed", |d| d.line_through())
            .child(e.content.clone());
        h_flex().items_center().gap(px(8.)).py(px(2.)).text_size(text(14.)).text_color(t.muted).child(checkbox).child(label)
    };
    v_flex().mt(px(8.)).children(entries.iter().map(entry))
}

/// Renders a capped diff box for a single file (reused by permission cards).
pub fn render_diff_preview(old: Option<&str>, new: &str, cx: &App) -> Div {
    let t = tokens(cx);
    let mono = cx.theme().mono_font_family.clone();
    let changes = diff(old.unwrap_or_default(), new);
    let mut box_el = v_flex()
        .w_full()
        .px(px(12.))
        .py(px(10.))
        .rounded(px(8.))
        .border_1()
        .border_color(t.border)
        .bg(t.code_bg)
        .font_family(mono)
        .text_size(text(12.))
        .line_height(relative(1.5))
        .text_color(t.muted);
    for (mark, lines) in changes {
        let (shown, _) = cap(&lines, LIMITS[0]);
        let line = div().px(px(4.)).w_full().child(shown.to_owned());
        let line = match mark {
            Mark::Same => line,
            Mark::Removed => line.bg(t.del_bg),
            Mark::Added => line.bg(t.add_bg),
        };
        box_el = box_el.child(line);
    }
    box_el
}

/// A running call shows a spinner instead of the word.
pub fn status_label(status: &str) -> &str {
    match status {
        "pending" => t!("Pending"),
        "in_progress" => t!("Running"),
        "completed" => t!("Done"),
        "failed" => t!("Failed"),
        other => other,
    }
}

/// `fmtDuration` of `Turn.tsx`.
pub fn duration_label(ms: u64) -> String {
    match ms {
        0..60_000 => t!("{seconds}s", seconds = format!("{:.1}", ms as f64 / 1000.)),
        _ => t!("{minutes}m {seconds}s", minutes = ms / 60_000, seconds = (ms % 60_000 + 500) / 1000),
    }
}

// ---- the row ----

/// A view that shows tool calls. What the user expanded is kept there, by item.
pub trait ToolHost: EventEmitter<OpenDiff> + Sized {
    /// `row`: where the view shows the item.
    fn toggle_item(&mut self, row: usize, item: usize, open: bool, cx: &mut Context<Self>);
    fn show_more(&mut self, row: usize, item: usize, cx: &mut Context<Self>);
}

/// One tool call. `opened`: how often "Show more" was pressed and what to show, if it is expanded.
pub fn tool_row<V: ToolHost>(
    row: usize,
    ix: usize,
    item: &ChatItem,
    opened: Option<(usize, Rc<Details>)>,
    cx: &Context<V>,
) -> AnyElement {
    let ChatItem::Tool { title, tool_kind, status, raw_input, .. } = item else { return Empty.into_any_element() };
    let t = tokens(cx);
    let mono = cx.theme().mono_font_family.clone();
    let icon_name = if tool_input::todo_entries(raw_input.as_ref()).is_some() {
        IconName::ListChecks
    } else {
        tool_icon(tool_kind, title)
    };
    let status_el = if status == "in_progress" {
        Spinner::new().xsmall().color(t.accent.into()).into_any_element()
    } else {
        let color = match status.as_str() {
            "completed" => t.ok,
            "failed" => t.danger,
            "pending" => t.warn,
            _ => t.muted,
        };
        div().flex_none().text_size(text(12.)).text_color(color).child(status_label(status).to_owned()).into_any_element()
    };
    let head = h_flex()
        .id(("step", ix))
        .w_full()
        .min_w_0()
        .items_center()
        .gap(px(8.))
        .py(px(2.))
        .text_color(t.muted)
        .child(Icon::new(icon_name).size(px(15.)).flex_none())
        .child(div().flex_1().min_w_0().truncate().font_family(mono).text_size(text(13.)).child(first_line(title)))
        .child(status_el);
    if !has_details(item) {
        return head.into_any_element();
    }
    let open = opened.is_some();
    let head = head
        .cursor_pointer()
        .hover(|s| s.text_color(t.text_2))
        .child(chevron(open))
        .on_click(cx.listener(move |this, _, _, cx| this.toggle_item(row, ix, !open, cx)));
    let Some((level, shown)) = opened else { return head.into_any_element() };
    v_flex().w_full().child(head).child(render_details(row, ix, level, &shown, cx)).into_any_element()
}

fn render_details<V: ToolHost>(row: usize, ix: usize, level: usize, shown: &Details, cx: &Context<V>) -> Div {
    let t = tokens(cx);
    let mono = cx.theme().mono_font_family.clone();
    let mut body = v_flex()
        .mt(px(6.))
        .mb(px(4.))
        .ml(px(7.))
        .pl(px(16.))
        .border_l_2()
        .border_color(t.border);

    if !shown.locations.is_empty() {
        let locations = shown.locations.iter().enumerate().map(|(loc_ix, loc)| {
            let id_base = ix * 64 + loc_ix;
            let path_el = match loc.inside.clone() {
                Some(rel) => div()
                    .id(("tool-loc", id_base))
                    .font_family(mono.clone())
                    .text_size(text(12.))
                    .text_color(t.muted)
                    .cursor_pointer()
                    .hover(|s| s.text_color(t.accent).underline())
                    .tooltip(tip(t!("Open in editor")))
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(OpenDiff(Doc::file(rel.clone())))))
                    .child(loc.label.clone())
                    .into_any_element(),
                None => div()
                    .font_family(mono.clone())
                    .text_size(text(12.))
                    .text_color(t.muted)
                    .child(loc.label.clone())
                    .into_any_element(),
            };
            let diff_btn = shown.edit.then_some(loc.inside.clone()).flatten().map(|rel| {
                div()
                    .id(("tool-diff", id_base))
                    .px(px(6.))
                    .py(px(1.))
                    .border_1()
                    .border_color(t.border)
                    .rounded(px(4.))
                    .text_size(text(11.))
                    .text_color(t.muted)
                    .cursor_pointer()
                    .hover(|s| s.text_color(t.accent).border_color(t.accent))
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(OpenDiff(Doc::diff(rel.clone(), false)))))
                    .child(t!("View changes"))
            });
            h_flex().items_center().gap(px(6.)).max_w_full().child(path_el).children(diff_btn)
        });
        body = body.child(h_flex().flex_wrap().gap(px(6.)).children(locations));
    }

    let mut i = 0;
    while i < shown.blocks.len() {
        match &shown.blocks[i] {
            Block::Path(path) => {
                body = body.child(div().mt(px(4.)).font_family(mono.clone()).text_size(text(12.)).text_color(t.muted).child(path.clone()));
                i += 1;
            }
            Block::Note(note) => {
                body = body.child(div().text_size(text(12.)).text_color(t.muted).child(note.clone()));
                i += 1;
            }
            Block::Command(cmd) => {
                body = body.child(
                    div()
                        .w_full()
                        .my(px(6.))
                        .px(px(14.))
                        .py(px(9.))
                        .rounded(px(10.))
                        .border_1()
                        .border_color(t.border)
                        .bg(t.code_bg)
                        .font_family(mono.clone())
                        .text_size(text(12.5))
                        .line_height(relative(1.5))
                        .text_color(t.text_2)
                        .child(cmd.clone()),
                );
                i += 1;
            }
            Block::Plan(entries) => {
                let done = entries.iter().filter(|e| e.status == "completed").count();
                body = body.child(
                    v_flex()
                        .w_full()
                        .my(px(6.))
                        .px(px(12.))
                        .py(px(10.))
                        .rounded(px(10.))
                        .border_1()
                        .border_color(t.border)
                        .child(
                            h_flex()
                                .items_center()
                                .gap(px(6.))
                                .text_size(text(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.muted)
                                .child(Icon::new(IconName::ListChecks).size(px(15.)))
                                .child(t!("Plan"))
                                .child(format!("{done}/{}", entries.len())),
                        )
                        .child(render_plan_entries(entries, cx)),
                );
                i += 1;
            }
            Block::Image { image, label } => {
                if let Some(ToolImage(img_arc)) = image {
                    let muted = t.muted;
                    let fallback_label = label.clone();
                    let fallback = move || {
                        h_flex()
                            .items_center()
                            .gap(px(6.))
                            .px(px(8.))
                            .py(px(6.))
                            .text_size(text(12.))
                            .text_color(muted)
                            .child(Icon::new(IconName::Image).size(px(14.)).flex_none())
                            .child(fallback_label.clone())
                            .into_any_element()
                    };
                    body = body.child(
                        v_flex()
                            .my(px(6.))
                            .gap(px(4.))
                            .child(
                                div()
                                    .max_w_full()
                                    .rounded(px(8.))
                                    .border_1()
                                    .border_color(t.border)
                                    .bg(t.code_bg)
                                    .p(px(4.))
                                    .overflow_hidden()
                                    .child(
                                        img(img_arc.clone())
                                            .max_w(px(360.))
                                            .max_h(px(260.))
                                            .object_fit(ObjectFit::Contain)
                                            .with_fallback(fallback),
                                    ),
                            )
                            .child(div().text_size(text(11.5)).text_color(t.muted).child(label.clone())),
                    );
                } else {
                    body = body.child(
                        h_flex()
                            .my(px(4.))
                            .items_center()
                            .gap(px(6.))
                            .text_size(text(12.))
                            .text_color(t.muted)
                            .child(Icon::new(IconName::Image).size(px(13.)).flex_none())
                            .child(label.clone()),
                    );
                }
                i += 1;
            }
            Block::Text(text) => {
                body = body.child(
                    div()
                        .w_full()
                        .my(px(8.))
                        .px(px(14.))
                        .py(px(12.))
                        .rounded(px(10.))
                        .border_1()
                        .border_color(t.border)
                        .bg(t.code_bg)
                        .font_family(mono.clone())
                        .text_size(crate::theme::text(12.5))
                        .line_height(relative(1.55))
                        .text_color(t.muted)
                        .child(text.clone()),
                );
                i += 1;
            }
            Block::Lines(_, _) => {
                let mut box_el = v_flex()
                    .w_full()
                    .my(px(8.))
                    .px(px(14.))
                    .py(px(12.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(t.border)
                    .bg(t.code_bg)
                    .font_family(mono.clone())
                    .text_size(text(12.5))
                    .line_height(relative(1.55))
                    .text_color(t.muted);
                while let Some(Block::Lines(mark, text)) = shown.blocks.get(i) {
                    let line = div().px(px(4.)).w_full().child(text.clone());
                    let line = match mark {
                        Mark::Same => line,
                        Mark::Removed => line.bg(t.del_bg),
                        Mark::Added => line.bg(t.add_bg),
                    };
                    box_el = box_el.child(line);
                    i += 1;
                }
                body = body.child(box_el);
            }
        }
    }

    match (shown.cut, is_last_level(level)) {
        (false, _) => body,
        (true, true) => body.child(div().pt_1().text_size(text(12.)).text_color(t.muted).child(t!("Too long to show in full"))),
        (true, false) => body.child(
            h_flex().pt_1().child(
                Button::new(("more", ix))
                    .ghost()
                    .xsmall()
                    .label(t!("Show more"))
                    .on_click(cx.listener(move |this, _, _, cx| this.show_more(row, ix, cx))),
            ),
        ),
    }
}

pub fn chevron(open: bool) -> Icon {
    Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).size(px(14.))
}

pub fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;
    use serde_json::{Value, json};

    fn tool(content: Value, input: Value) -> ChatItem {
        serde_json::from_value(json!({
            "kind": "tool", "id": "1", "toolCallId": "c", "title": "Edit", "toolKind": "edit", "status": "completed",
            "content": content, "locations": [{ "path": "a.rs", "line": 3 }], "rawInput": input,
        }))
        .unwrap()
    }

    #[test]
    fn a_diff_shows_only_what_changed() {
        let item = tool(json!([{ "type": "diff", "path": "a.rs", "oldText": "1\n2\n3\n4\n5\n6", "newText": "1\n2\n3\nfour\n5\n6" }]), json!({}));
        assert_eq!(
            details(&item, 0, "/w").blocks,
            [
                Block::Path("a.rs".into()),
                Block::Lines(Mark::Same, "  2\n  3".into()),
                Block::Lines(Mark::Removed, "- 4".into()),
                Block::Lines(Mark::Added, "+ four".into()),
                Block::Lines(Mark::Same, "  5\n  6".into()),
            ]
        );
        assert_eq!(diff("", "새 파일"), [(Mark::Added, "+ 새 파일".to_owned())]);
    }

    #[test]
    fn long_output_is_cut_until_more_is_asked_for() {
        let long = "한 줄\n".repeat(500);
        let item = tool(json!([{ "type": "content", "content": { "type": "text", "text": long } }]), json!(null));
        let shown = |level| {
            let Details { blocks, cut, .. } = details(&item, level, "/w");
            match &blocks[0] {
                Block::Text(text) => (text.lines().count(), cut),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(shown(0), (60, true));
        assert_eq!(shown(1), (500, false));
        // One endless line is cut by size, between characters.
        assert_eq!(cap("한글", (9, 4)), ("한", true));
        assert_eq!(cap("끝\n", (1, 99)), ("끝", false));
    }

    #[test]
    fn a_call_without_output_shows_its_input() {
        let item = tool(json!([]), json!({ "command": "ls" }));
        assert_eq!(details(&item, 0, "/w").blocks[0], Block::Text("{\n  \"command\": \"ls\"\n}".into()));
    }

    #[test]
    fn only_paths_inside_the_folder_become_relative() {
        let inside = |path| relative_to("/work/app", path);
        assert_eq!(inside("/work/app/src/a.rs").as_deref(), Some("src/a.rs"));
        assert_eq!(inside("/work/app//./src/a.rs").as_deref(), Some("src/a.rs"));
        assert_eq!(relative_to("/work/app/", "/work/app/a.txt").as_deref(), Some("a.txt"));
        assert_eq!(relative_to("C:\\Work\\App", "c:/Work/App/src/lib.rs").as_deref(), Some("src/lib.rs"));
        assert_eq!(relative_to("/", "/a").as_deref(), Some("a"));
        for outside in ["/work/app", "/work/app/", "/work/app2/a.txt", "/work/a.txt", "/work/app/../b", "src/a.rs", ""] {
            assert_eq!(inside(outside), None, "{outside}");
        }
        assert_eq!(relative_to("", "a.rs"), None);
        assert_eq!(relative_to("", "/a"), None);
    }

    #[test]
    fn locations_tell_whether_they_are_in_the_folder() {
        let item = tool(json!([]), json!(null));
        let shown = details(&item, 0, "/w");
        assert_eq!(shown.locations, [Location { label: "a.rs:3".into(), inside: None }]);
        assert!(shown.edit);
    }

    #[test]
    fn tools_have_an_icon_by_kind_and_shells_by_name() {
        let icons = [("read", "Read a"), ("edit", "Edit a"), ("other", "bash -c ls"), ("other", "shipping"), ("", "Run_Command: x")];
        let expected =
            [IconName::FileText, IconName::FilePen, IconName::Terminal, IconName::Wrench, IconName::Terminal];
        for ((kind, title), expected) in icons.into_iter().zip(expected) {
            assert_eq!(tool_icon(kind, title).path(), expected.path(), "{title}");
        }
    }

    #[test]
    fn durations() {
        assert_eq!(duration_label(12_345), "12.3s");
        assert_eq!(duration_label(59_700), "59.7s");
        assert_eq!(duration_label(125_000), "2m 5s");
    }

    #[test]
    fn shell_command_and_description_stay_visible_after_output() {
        let item: ChatItem = serde_json::from_value(json!({
            "kind": "tool", "id": "1", "toolCallId": "c", "title": "ls -la", "toolKind": "execute", "status": "completed",
            "content": [{ "type": "content", "content": { "type": "text", "text": "Cargo.toml\nsrc" } }],
            "locations": [],
            "rawInput": { "command": "ls -la", "description": "List workspace files" }
        }))
        .unwrap();
        assert_eq!(
            details(&item, 0, "/w").blocks,
            [
                Block::Note("List workspace files".into()),
                Block::Command("$ ls -la".into()),
                Block::Text("Cargo.toml\nsrc".into()),
            ]
        );
    }

    #[test]
    fn todos_render_as_plan_blocks_not_json() {
        let item: ChatItem = serde_json::from_value(json!({
            "kind": "tool", "id": "1", "toolCallId": "c", "title": "Update todos (1/2)", "toolKind": "think", "status": "completed",
            "content": [{ "type": "content", "content": { "type": "text", "text": "Updated todo list" } }],
            "locations": [],
            "rawInput": { "todos": [
                { "content": "Read files", "status": "completed" },
                { "content": "Run tests", "status": "in_progress" }
            ] }
        }))
        .unwrap();
        let blocks = details(&item, 0, "/w").blocks;
        assert_eq!(blocks.len(), 1);
        match &blocks[0] {
            Block::Plan(entries) => {
                assert_eq!(entries.len(), 2);
                assert_eq!(entries[0].content, "Read files");
                assert_eq!(entries[0].status, "completed");
                assert_eq!(entries[1].status, "in_progress");
            }
            other => panic!("expected Block::Plan, got {other:?}"),
        }
    }

    #[test]
    fn image_tool_output_decodes_or_falls_back_without_base64() {
        // Valid base64 PNG bytes -> decoded gpui::Image + short label.
        let png_b64 = "iVBORw0KGgo=";
        let item: ChatItem = serde_json::from_value(json!({
            "kind": "tool", "id": "1", "toolCallId": "c", "title": "Read a.png", "toolKind": "read", "status": "completed",
            "content": [{ "type": "content", "content": { "type": "image", "mimeType": "image/png", "data": png_b64 } }],
            "locations": []
        }))
        .unwrap();
        let blocks = details(&item, 0, "/w").blocks;
        match &blocks[0] {
            Block::Image { image, label } => {
                assert!(image.is_some());
                assert_eq!(label.as_ref(), "Image (PNG, 8 B)");
            }
            other => panic!("expected Block::Image, got {other:?}"),
        }

        // Unsupported format or corrupt base64 -> text fallback, never raw base64.
        let bad: ChatItem = serde_json::from_value(json!({
            "kind": "tool", "id": "2", "toolCallId": "c2", "title": "Read x.tiff", "toolKind": "read", "status": "completed",
            "content": [{ "type": "content", "content": { "type": "image", "mimeType": "image/tiff", "data": "AAAA" } }],
            "locations": []
        }))
        .unwrap();
        match &details(&bad, 0, "/w").blocks[0] {
            Block::Image { image, label } => {
                assert!(image.is_none());
                assert_eq!(label.as_ref(), "Image (TIFF, 3 B)");
            }
            other => panic!("expected Block::Image fallback, got {other:?}"),
        }
    }
}
