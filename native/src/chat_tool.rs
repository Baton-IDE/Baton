//! A tool call: what it shows expanded, small labels, and its row in the chat and the panel's Activity tab.

use std::{path::PathBuf, rc::Rc, sync::Arc};

use baton_model::{ChatItem, PlanEntry, ToolCallContent, tool_input};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme as _, Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    spinner::Spinner,
    text::TextViewState,
    v_flex,
};
use gpui_kit_assets::IconName;

use crate::{
    chat_links::{
        ImagePending, LocalImageKey, OpenFile, ToolLocalImage, is_supported_image_ext, is_supported_image_mime, lexical_inside_root,
    },
    chat_pane::{OpenDiff, chat_markdown_view},
    code::{Doc, Place},
    shell_menu::tip,
    theme::{text, tokens},
};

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
    /// Markdown prose output from tools like sub-agents, plans, web fetch, and web search.
    Markdown(SharedString),
    /// Neighbouring lines of one kind, each with its sign. Runs of one diff follow each other.
    Lines(Mark, SharedString),
    /// A todo / plan list from `rawInput`.
    Plan(Vec<PlanEntry>),
    /// An inline image from tool output, or its short text fallback when it cannot be decoded.
    Image {
        image: Option<ToolImage>,
        label: SharedString,
    },
    /// A local image file inside the chat's folder referenced by a `resource_link` or `location`.
    LocalImage {
        path: PathBuf,
        rel: String,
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
    /// Optional 1-based line number to jump to in the editor.
    pub place: Option<Place>,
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

/// Decoded inline images carried by a tool call's output, in order.
pub fn tool_images(item: &ChatItem) -> Vec<(Option<ToolImage>, SharedString)> {
    let ChatItem::Tool { content, .. } = item else { return Vec::new() };
    content
        .iter()
        .filter_map(tool_input::tool_content_image)
        .map(|info| {
            let label: SharedString = tool_input::image_label(info.mime_type, info.data).into();
            let image = decode_tool_image(info.mime_type, info.data);
            (image, label)
        })
        .collect()
}

/// Whether a tool's text output should be rendered as Markdown prose rather than monospace.
/// Only prose-oriented tool kinds (`think` for sub-agents/tasks, `switch_mode` for plans, `fetch`
/// for web fetch/search) qualify, and structured/raw payloads (JSON, HTML/XML, diffs, grep output,
/// ANSI logs) stay monospace.
pub fn is_prose_tool_text(tool_kind: &str, text: &str) -> bool {
    if !matches!(tool_kind, "think" | "switch_mode" | "fetch") {
        return false;
    }
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.contains("\x1b[") {
        return false;
    }
    // Raw JSON payloads (full or truncated).
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        if serde_json::from_str::<serde_json::Value>(trimmed).is_ok() {
            return false;
        }
        let after = trimmed[1..].trim_start();
        if after.starts_with('"') || after.starts_with('{') || after.starts_with('[') {
            return false;
        }
    }
    // Raw HTML or XML documents.
    let lower_head: String = trimmed.chars().take(32).collect::<String>().to_ascii_lowercase();
    if lower_head.starts_with("<!doctype") || lower_head.starts_with("<html") || lower_head.starts_with("<?xml") {
        return false;
    }
    // Unified diffs.
    if trimmed.starts_with("diff --git ")
        || (trimmed.starts_with("--- ") && trimmed.contains("\n+++ ") && trimmed.contains("\n@@ "))
    {
        return false;
    }
    // Grep-like `path:line:...` output.
    let sample: Vec<&str> = trimmed.lines().filter(|l| !l.trim().is_empty()).take(10).collect();
    if sample.len() >= 2 {
        let grep_lines = sample.iter().filter(|line| looks_like_grep_line(line)).count();
        if grep_lines * 4 >= sample.len() * 3 {
            return false;
        }
    }
    true
}

fn looks_like_grep_line(line: &str) -> bool {
    let Some((first, rest)) = line.split_once(':') else {
        return false;
    };
    if first.is_empty() || first.contains(char::is_whitespace) {
        return false;
    }
    let Some((num, _)) = rest.split_once(':') else {
        return false;
    };
    !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit())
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
            let (label, place) = match l.line {
                Some(line) if line > 0 => (
                    format!("{}:{line}", l.path),
                    usize::try_from(line).ok().map(|line| Place { line, column: 1 }),
                ),
                _ => (l.path.clone(), None),
            };
            Location { label: label.into(), inside: relative_to(root, &l.path), place }
        })
        .collect();
    let mut capped = |text: &str| {
        let (text, cut) = cap(text.trim_end_matches(['\r', '\n']), limit);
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

    let mut has_inline_image = false;
    let mut seen_local_images: Vec<String> = Vec::new();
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
                has_inline_image = true;
                let info = tool_input::tool_content_image(other).unwrap();
                let label: SharedString = tool_input::image_label(info.mime_type, info.data).into();
                let image = decode_tool_image(info.mime_type, info.data);
                out.blocks.push(Block::Image { image, label });
            }
            ToolCallContent::Content { content: Some(block), .. } if block.block_type == "resource_link" => {
                let name = block.extra.get("name").and_then(serde_json::Value::as_str);
                let uri = block.extra.get("uri").and_then(serde_json::Value::as_str);
                let mime = block
                    .extra
                    .get("mimeType")
                    .or_else(|| block.extra.get("mime_type"))
                    .and_then(serde_json::Value::as_str);
                if let Some(u) = uri
                    && (mime.is_some_and(is_supported_image_mime) || is_supported_image_ext(u))
                    && let Some((path, rel)) = lexical_inside_root(root, u)
                {
                    if !seen_local_images.contains(&rel) {
                        seen_local_images.push(rel.clone());
                        let label: SharedString = name.unwrap_or(&rel).to_owned().into();
                        out.blocks.push(Block::LocalImage { path, rel, label });
                    }
                    continue;
                }
                let text = match (name, uri) {
                    (Some(n), Some(u)) => format!("{n} ({u})"),
                    (Some(n), None) => n.to_owned(),
                    (None, Some(u)) => u.to_owned(),
                    (None, None) => json(&serde_json::to_value(part).unwrap_or_default()),
                };
                out.blocks.push(Block::Text(capped(&text)));
            }
            other => {
                if let Some(raw_text) = other.as_text() {
                    if is_prose_tool_text(tool_kind, raw_text) {
                        out.blocks.push(Block::Markdown(capped(raw_text)));
                    } else {
                        out.blocks.push(Block::Text(capped(raw_text)));
                    }
                } else {
                    let text = json(&serde_json::to_value(other).unwrap_or_default());
                    out.blocks.push(Block::Text(capped(&text)));
                }
            }
        }
    }
    if !has_inline_image {
        for loc in locations {
            if seen_local_images.len() >= 4 {
                break;
            }
            if is_supported_image_ext(&loc.path)
                && let Some((path, rel)) = lexical_inside_root(root, &loc.path)
                && !seen_local_images.contains(&rel)
            {
                seen_local_images.push(rel.clone());
                let label: SharedString = rel.clone().into();
                out.blocks.push(Block::LocalImage { path, rel, label });
            }
        }
    }
    if let (true, false, Some(input)) = (content.is_empty(), handled_input, raw_input) {
        out.blocks.push(Block::Text(capped(&json(input))));
    }
    out
}

/// Renders an inline tool image or its short fallback label (reused by `ChatPane` for generated images).
pub fn render_image(image: Option<&ToolImage>, label: &SharedString, cx: &App) -> AnyElement {
    let t = tokens(cx);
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
            .child(div().text_size(text(11.5)).text_color(t.muted).child(label.clone()))
            .into_any_element()
    } else {
        h_flex()
            .my(px(4.))
            .items_center()
            .gap(px(6.))
            .text_size(text(12.))
            .text_color(t.muted)
            .child(Icon::new(IconName::Image).size(px(13.)).flex_none())
            .child(label.clone())
            .into_any_element()
    }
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
    fn watch_tool_image(&mut self, _row: usize, _item: usize, _key: LocalImageKey, _cx: &mut Context<Self>) {}
}

/// Renders one `Block::Markdown` inside tool details, keeping a keyed `TextViewState` across frames.
#[derive(IntoElement)]
struct ToolMarkdown {
    id: ElementId,
    text: SharedString,
    cwd: SharedString,
    item: usize,
    on_open: OpenFile,
    on_pending: Option<ImagePending>,
}

impl RenderOnce for ToolMarkdown {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let initial = self.text.clone();
        let state = window.use_keyed_state(self.id, cx, move |_, cx| TextViewState::markdown(initial.as_str(), cx));
        state.update(cx, |s, cx| s.set_text(self.text.as_str(), cx));
        let t = tokens(cx);
        div()
            .w_full()
            .my(px(8.))
            .px(px(14.))
            .py(px(10.))
            .rounded(px(10.))
            .border_1()
            .border_color(t.border)
            .bg(t.surface_2)
            .text_color(t.text_2)
            .child(
                chat_markdown_view(&state, 13., self.cwd.as_ref(), self.item, self.on_open, self.on_pending, cx)
                    .text_color(t.text_2),
            )
    }
}

/// One tool call. `opened`: how often "Show more" was pressed and what to show, if it is expanded.
pub fn tool_row<V: ToolHost>(
    row: usize,
    ix: usize,
    item: &ChatItem,
    opened: Option<(usize, Rc<Details>)>,
    cwd: &str,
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
    v_flex().w_full().child(head).child(render_details(row, ix, level, &shown, cwd, cx)).into_any_element()
}

fn render_details<V: ToolHost>(row: usize, ix: usize, level: usize, shown: &Details, cwd: &str, cx: &Context<V>) -> Div {
    let t = tokens(cx);
    let mono = cx.theme().mono_font_family.clone();
    let weak_open = cx.weak_entity();
    let on_open: OpenFile = Arc::new(move |doc, place, cx| {
        let _ = weak_open.update(cx, |_, cx| cx.emit(OpenDiff(doc, place)));
    });
    let weak_img = cx.weak_entity();
    let on_pending: ImagePending = Arc::new(move |key, cx| {
        let _ = weak_img.update(cx, |this, cx| this.watch_tool_image(row, ix, key, cx));
    });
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
            let place = loc.place;
            let path_el = match loc.inside.clone() {
                Some(rel) => div()
                    .id(("tool-loc", id_base))
                    .font_family(mono.clone())
                    .text_size(text(12.))
                    .text_color(t.muted)
                    .cursor_pointer()
                    .hover(|s| s.text_color(t.accent).underline())
                    .tooltip(tip(t!("Open in editor")))
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(OpenDiff(Doc::file(rel.clone()), place))))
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
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(OpenDiff(Doc::diff(rel.clone(), false), None))))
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
                body = body.child(render_image(image.as_ref(), label, cx));
                i += 1;
            }
            Block::LocalImage { path, rel, label } => {
                body = body.child(ToolLocalImage::new(
                    ("tool-local-img", ix * 64 + i),
                    LocalImageKey::within(path.clone(), PathBuf::from(cwd), ix),
                    rel.clone(),
                    label.clone(),
                    on_open.clone(),
                    Some(on_pending.clone()),
                ));
                i += 1;
            }
            Block::Markdown(md_text) => {
                body = body.child(ToolMarkdown {
                    id: ("tool-md", ix * 64 + i).into(),
                    text: md_text.clone(),
                    cwd: SharedString::from(cwd.to_owned()),
                    item: ix,
                    on_open: on_open.clone(),
                    on_pending: Some(on_pending.clone()),
                });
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

/// The first line with words of a thought, without its Markdown signs (`**Planning**`).
pub fn thought_line(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|line| line.chars().any(char::is_alphanumeric)).unwrap_or_default();
    line.trim_start_matches(['#', '>', ' ']).replace("**", "").replace('`', "")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn a_closed_thought_shows_its_first_words_without_signs() {
        assert_eq!(thought_line("\n**Planning the `fix`**\n\nmore"), "Planning the fix");
        assert_eq!(thought_line("## Next: 2 * 3"), "Next: 2 * 3");
        assert_eq!(thought_line(""), "");
    }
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
        assert_eq!(shown.locations, [Location { label: "a.rs:3".into(), inside: None, place: Some(Place { line: 3, column: 1 }) }]);
        assert!(shown.edit);
    }

    #[test]
    fn prose_tools_use_markdown_while_code_and_raw_payloads_stay_monospace() {
        let mk = |kind: &str, text: &str| -> ChatItem {
            serde_json::from_value(json!({
                "kind": "tool", "id": "1", "toolCallId": "c", "title": "T", "toolKind": kind, "status": "completed",
                "content": [{ "type": "content", "content": { "type": "text", "text": text } }],
                "locations": [], "rawInput": null,
            }))
            .unwrap()
        };
        // Claude sub-agent (think), plan (switch_mode), web fetch/search (fetch) -> Markdown.
        for kind in ["think", "switch_mode", "fetch"] {
            let item = mk(kind, "## Summary\n\nFound **3** matches.");
            assert_eq!(details(&item, 0, "/w").blocks, [Block::Markdown("## Summary\n\nFound **3** matches.".into())], "{kind}");
        }
        // Shortening (`LIMITS`) still applies to Markdown blocks.
        let long_md = "- item\n".repeat(100);
        let d0 = details(&mk("think", &long_md), 0, "/w");
        assert!(d0.cut);
        assert!(matches!(&d0.blocks[0], Block::Markdown(s) if s.lines().count() == 60));
        let d1 = details(&mk("think", &long_md), 1, "/w");
        assert!(!d1.cut);

        // Execute, read, edit, search stay monospace even if the text looks like prose.
        for kind in ["execute", "read", "edit", "search", "other"] {
            let item = mk(kind, "## README\n\nSome prose.");
            assert!(matches!(details(&item, 0, "/w").blocks[0], Block::Text(_)), "{kind}");
        }
        // Structured / raw payloads inside prose kinds stay monospace.
        for raw in [
            "{\"ok\": true, \"count\": 2}",
            "<!DOCTYPE html><html><body>hi</body></html>",
            "src/a.rs:10:fn main()\nsrc/b.rs:20:fn foo()",
            "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs",
            "\x1b[32mgreen\x1b[0m",
        ] {
            assert!(matches!(details(&mk("fetch", raw), 0, "/w").blocks[0], Block::Text(_)), "{raw}");
        }
    }

    #[test]
    fn resource_link_and_location_images_within_folder_produce_local_previews() {
        let item: ChatItem = serde_json::from_value(json!({
            "kind": "tool", "id": "1", "toolCallId": "c", "title": "Screenshot", "toolKind": "other", "status": "completed",
            "content": [
                { "type": "content", "content": { "type": "resource_link", "name": "Shot", "uri": "file:///w/shots/a.png", "mimeType": "image/png" } },
                { "type": "content", "content": { "type": "resource_link", "name": "Remote", "uri": "https://example.com/b.png", "mimeType": "image/png" } },
                { "type": "content", "content": { "type": "resource_link", "name": "Outside", "uri": "file:///other/c.png", "mimeType": "image/png" } },
            ],
            "locations": [
                { "path": "/w/shots/a.png" },
                { "path": "/w/shots/d.svg" },
                { "path": "/outside/e.png" },
            ],
        }))
        .unwrap();
        let blocks = details(&item, 0, "/w").blocks;
        assert_eq!(
            blocks,
            [
                Block::LocalImage { path: PathBuf::from("/w").join("shots/a.png"), rel: "shots/a.png".into(), label: "Shot".into() },
                Block::Text("Remote (https://example.com/b.png)".into()),
                Block::Text("Outside (file:///other/c.png)".into()),
                Block::LocalImage { path: PathBuf::from("/w").join("shots/d.svg"), rel: "shots/d.svg".into(), label: "shots/d.svg".into() },
            ]
        );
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
