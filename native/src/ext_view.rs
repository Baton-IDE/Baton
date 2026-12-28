//! Renders one code-extension view (`Page`) in either the side bar or a main-area tab: toolbar, banner and the parts of
//! the body, each drawn by an entity of its own (`ext_list.rs`, `ext_form.rs`, …); plus the lucide-style icon lookup
//! table shared across extension UI.

use std::{cell::Cell, collections::HashMap, rc::Rc};

use baton_ext::page::{Banner, Body, Button as ExtButton, Direction, MAX_TOOLBAR, Page, Split, Tone};
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    spinner::Spinner,
};
use gpui_kit_assets::IconName;

use crate::{
    ext_code::{self, ExtCode},
    ext_form::{self, ExtForm},
    ext_host::{ExtHost, ExtState, PageKey},
    ext_list::{self, ExtList},
    ext_markdown::ExtMarkdown,
    ext_part::Part,
    ext_table::ExtTable,
    shell_frame::Frame,
    side_ui::{empty_page, head_button, head_row, note},
    theme::{Tokens, text, tokens},
};

const UNKNOWN_BODY_TEXT: &str = mark!("This version of Baton can't show this view. Update Baton.");

/// Registers the keys of lists, forms and codes.
pub fn bind_keys(cx: &mut App) {
    ext_list::bind_keys(cx);
    ext_form::bind_keys(cx);
    ext_code::bind_keys(cx);
}

/// Every lucide-style icon name Baton ships (from `gpui-kit-assets` default bundle and `ExtraIcons`),
/// sorted alphabetically for documentation and lookup.
pub const ICONS: &[(&str, IconName)] = &[
    ("a-large-small", IconName::ALargeSmall),
    ("arrow-down", IconName::ArrowDown),
    ("arrow-down-to-line", IconName::ArrowDownToLine),
    ("arrow-left", IconName::ArrowLeft),
    ("arrow-left-right", IconName::ArrowLeftRight),
    ("arrow-right", IconName::ArrowRight),
    ("arrow-up", IconName::ArrowUp),
    ("arrow-up-from-line", IconName::ArrowUpFromLine),
    ("asterisk", IconName::Asterisk),
    ("atom", IconName::Atom),
    ("ban", IconName::Ban),
    ("battery", IconName::Battery),
    ("battery-charging", IconName::BatteryCharging),
    ("battery-full", IconName::BatteryFull),
    ("battery-low", IconName::BatteryLow),
    ("battery-medium", IconName::BatteryMedium),
    ("battery-warning", IconName::BatteryWarning),
    ("bell", IconName::Bell),
    ("blocks", IconName::Blocks),
    ("book-open", IconName::BookOpen),
    ("bot", IconName::Bot),
    ("braces", IconName::Braces),
    ("building-2", IconName::Building2),
    ("calendar", IconName::Calendar),
    ("case-sensitive", IconName::CaseSensitive),
    ("chart-pie", IconName::ChartPie),
    ("check", IconName::Check),
    ("chevron-down", IconName::ChevronDown),
    ("chevron-left", IconName::ChevronLeft),
    ("chevron-right", IconName::ChevronRight),
    ("chevron-up", IconName::ChevronUp),
    ("chevrons-down-up", IconName::ChevronsDownUp),
    ("chevrons-up-down", IconName::ChevronsUpDown),
    ("circle-alert", IconName::CircleAlert),
    ("circle-check", IconName::CircleCheck),
    ("circle-user", IconName::CircleUser),
    ("circle-x", IconName::CircleX),
    ("clock", IconName::Clock),
    ("close", IconName::Close),
    ("cloud-download", IconName::CloudDownload),
    ("columns-2", IconName::Columns2),
    ("copy", IconName::Copy),
    ("cpu", IconName::Cpu),
    ("dash", IconName::Dash),
    ("delete", IconName::Delete),
    ("download", IconName::Download),
    ("ellipsis", IconName::Ellipsis),
    ("ellipsis-vertical", IconName::EllipsisVertical),
    ("external-link", IconName::ExternalLink),
    ("eye", IconName::Eye),
    ("eye-off", IconName::EyeOff),
    ("file", IconName::File),
    ("file-braces", IconName::FileBraces),
    ("file-code-corner", IconName::FileCodeCorner),
    ("file-diff", IconName::FileDiff),
    ("file-pen", IconName::FilePen),
    ("file-plus", IconName::FilePlus),
    ("file-text", IconName::FileText),
    ("files", IconName::Files),
    ("film", IconName::Film),
    ("folder", IconName::Folder),
    ("folder-closed", IconName::FolderClosed),
    ("folder-open", IconName::FolderOpen),
    ("folder-plus", IconName::FolderPlus),
    ("frame", IconName::Frame),
    ("gallery-vertical-end", IconName::GalleryVerticalEnd),
    ("git-branch", IconName::GitBranch),
    ("git-commit-horizontal", IconName::GitCommitHorizontal),
    ("github", IconName::Github),
    ("globe", IconName::Globe),
    ("hard-drive", IconName::HardDrive),
    ("heart", IconName::Heart),
    ("heart-off", IconName::HeartOff),
    ("image", IconName::Image),
    ("inbox", IconName::Inbox),
    ("info", IconName::Info),
    ("inspector", IconName::Inspector),
    ("layers", IconName::Layers),
    ("layout-dashboard", IconName::LayoutDashboard),
    ("list-checks", IconName::ListChecks),
    ("loader", IconName::Loader),
    ("loader-circle", IconName::LoaderCircle),
    ("lock", IconName::Lock),
    ("log-in", IconName::LogIn),
    ("map", IconName::Map),
    ("maximize", IconName::Maximize),
    ("memory-stick", IconName::MemoryStick),
    ("menu", IconName::Menu),
    ("message-circle-question-mark", IconName::MessageCircleQuestionMark),
    ("message-square", IconName::MessageSquare),
    ("mic", IconName::Mic),
    ("minimize", IconName::Minimize),
    ("minus", IconName::Minus),
    ("moon", IconName::Moon),
    ("network", IconName::Network),
    ("palette", IconName::Palette),
    ("panel-bottom", IconName::PanelBottom),
    ("panel-bottom-open", IconName::PanelBottomOpen),
    ("panel-left", IconName::PanelLeft),
    ("panel-left-close", IconName::PanelLeftClose),
    ("panel-left-open", IconName::PanelLeftOpen),
    ("panel-right", IconName::PanelRight),
    ("panel-right-close", IconName::PanelRightClose),
    ("panel-right-open", IconName::PanelRightOpen),
    ("paperclip", IconName::Paperclip),
    ("pause", IconName::Pause),
    ("pencil", IconName::Pencil),
    ("play", IconName::Play),
    ("plug", IconName::Plug),
    ("plus", IconName::Plus),
    ("redo", IconName::Redo),
    ("redo-2", IconName::Redo2),
    ("refresh-cw", IconName::RefreshCw),
    ("regex", IconName::Regex),
    ("replace", IconName::Replace),
    ("replace-all", IconName::ReplaceAll),
    ("resize-corner", IconName::ResizeCorner),
    ("rotate-cw", IconName::RotateCw),
    ("rows-2", IconName::Rows2),
    ("search", IconName::Search),
    ("settings", IconName::Settings),
    ("settings-2", IconName::Settings2),
    ("shield-check", IconName::ShieldCheck),
    ("sliders-horizontal", IconName::SlidersHorizontal),
    ("sort-ascending", IconName::SortAscending),
    ("sort-descending", IconName::SortDescending),
    ("square", IconName::Square),
    ("square-terminal", IconName::SquareTerminal),
    ("star", IconName::Star),
    ("star-fill", IconName::StarFill),
    ("star-off", IconName::StarOff),
    ("sun", IconName::Sun),
    ("tally-1", IconName::Tally1),
    ("terminal", IconName::Terminal),
    ("text-wrap", IconName::TextWrap),
    ("thumbs-down", IconName::ThumbsDown),
    ("thumbs-up", IconName::ThumbsUp),
    ("trash", IconName::Trash),
    ("triangle-alert", IconName::TriangleAlert),
    ("undo", IconName::Undo),
    ("undo-2", IconName::Undo2),
    ("upload", IconName::Upload),
    ("user", IconName::User),
    ("users", IconName::Users),
    ("whole-word", IconName::WholeWord),
    ("window-close", IconName::WindowClose),
    ("window-maximize", IconName::WindowMaximize),
    ("window-minimize", IconName::WindowMinimize),
    ("window-restore", IconName::WindowRestore),
    ("workflow", IconName::Workflow),
    ("wrench", IconName::Wrench),
];

/// Every supported lucide-style icon name, for docs and validation.
#[allow(dead_code)]
pub fn icon_names() -> impl Iterator<Item = &'static str> {
    ICONS.iter().map(|(name, _)| *name)
}

/// Resolves a lucide-style icon name (e.g. `list-checks`) to a bundled [`IconName`];
/// unknown names fall back to [`IconName::Blocks`].
pub fn icon_by_name(name: Option<&str>) -> IconName {
    let Some(name) = name else { return IconName::Blocks };
    ICONS.binary_search_by_key(&name, |(key, _)| *key).map_or(IconName::Blocks, |idx| ICONS[idx].1)
}

pub fn tone_color(tone: Tone, t: Tokens) -> Rgba {
    match tone {
        Tone::Normal => t.text,
        Tone::Muted => t.muted,
        Tone::Accent => t.accent,
        Tone::Ok => t.ok,
        Tone::Warn => t.warn,
        Tone::Danger => t.danger,
    }
}

/// Toolbar buttons for a side-bar extension view, rendered inside `Shell::side_card`'s head bar.
pub fn head_buttons(frame: &Entity<Frame>, ext: &str, view: &str, cx: &App) -> Div {
    let host = frame.read(cx).ext_host.clone();
    toolbar_buttons(Part { host, key: PageKey::side(ext, view), path: String::new() }, cx)
}

fn toolbar_buttons(part: Part, cx: &App) -> Div {
    let snap = part.host.read(cx).page(&part.key.ext, &part.key.view, &part.key.key);
    let mut row = div().flex().flex_none().items_center().gap(px(2.));
    let Some(page) = snap.page else { return row };
    if snap.loading {
        row = row.child(div().flex().items_center().px(px(2.)).child(Spinner::new().xsmall()));
    }
    const IDS: [&str; MAX_TOOLBAR] = ["ext-tb-0", "ext-tb-1", "ext-tb-2", "ext-tb-3", "ext-tb-4", "ext-tb-5"];
    for ((idx, button), id) in page.toolbar.iter().enumerate().zip(IDS) {
        let place = format!("toolbar:{idx}");
        let enabled = !button.disabled && !part.runs(&place, cx);
        let mut el = head_button(id, icon_by_name(button.icon.as_deref()), button.label.clone(), enabled, cx);
        if enabled {
            let (part, invoke) = (part.clone(), button.invoke.clone());
            el = el.on_click(move |_, _, cx| part.run(&place, &invoke, cx));
        }
        row = row.child(el);
    }
    row
}

// ---- ExtView GPUI entity ----

/// Smallest size of a part beside a divider.
const PART_MIN: f32 = 60.;

/// What draws a part. Those that say something, like a message, are drawn by [`ExtView`] itself.
#[derive(Clone)]
enum PartView {
    List(Entity<ExtList>),
    Form(Entity<ExtForm>),
    Code(Entity<ExtCode>),
    Table(Entity<ExtTable>),
    Markdown(Entity<ExtMarkdown>),
}

macro_rules! each_view {
    ($self:expr, $view:ident => $body:expr) => {
        match $self {
            PartView::List($view) => $body,
            PartView::Form($view) => $body,
            PartView::Code($view) => $body,
            PartView::Table($view) => $body,
            PartView::Markdown($view) => $body,
        }
    };
}

impl PartView {
    fn new(body: &Body, part: Part, page: Rc<Page>, window: &mut Window, cx: &mut App) -> Option<Self> {
        Some(match body {
            Body::List { .. } => Self::List(cx.new(|cx| ExtList::new(part, page, window, cx))),
            Body::Form(_) => Self::Form(cx.new(|cx| ExtForm::new(part, page, window, cx))),
            Body::Code(_) => Self::Code(cx.new(|cx| ExtCode::new(part, page, window, cx))),
            Body::Table(_) => Self::Table(cx.new(|cx| ExtTable::new(part, page, window, cx))),
            Body::Markdown { .. } => Self::Markdown(cx.new(|cx| ExtMarkdown::new(part, page, window, cx))),
            Body::Message { .. } | Body::Loading { .. } | Body::Split(_) | Body::Unknown => return None,
        })
    }

    fn draws(&self, body: &Body) -> bool {
        matches!(
            (self, body),
            (Self::List(_), Body::List { .. })
                | (Self::Form(_), Body::Form(_))
                | (Self::Code(_), Body::Code(_))
                | (Self::Table(_), Body::Table(_))
                | (Self::Markdown(_), Body::Markdown { .. })
        )
    }

    fn set_page(&self, page: Rc<Page>, window: &mut Window, cx: &mut App) {
        each_view!(self, view => view.update(cx, |view, cx| view.set_page(page, window, cx)));
    }

    fn focus(&self, window: &mut Window, cx: &mut App) {
        each_view!(self, view => view.update(cx, |view, cx| view.focus(window, cx)));
    }

    fn element(&self) -> AnyElement {
        each_view!(self, view => view.clone().into_any_element())
    }
}

struct Shown {
    view: PartView,
    /// Around the view, to tell whether the focus is in it.
    focus: FocusHandle,
}

#[derive(Default)]
struct SplitState {
    /// The first part's share, once the user moved the divider.
    share: Option<f32>,
    /// Where the split was last drawn.
    area: Rc<Cell<Bounds<Pixels>>>,
}

struct Dragging {
    path: String,
    right: bool,
    /// From the divider to the pointer.
    grab: f32,
}

/// `share` of `length` with room for both parts.
fn fit_share(share: f32, length: f32) -> f32 {
    if length <= 2. * PART_MIN { 0.5 } else { share.clamp(PART_MIN / length, 1. - PART_MIN / length) }
}

pub struct ExtView {
    host: Entity<ExtHost>,
    key: PageKey,
    is_tab: bool,
    page: Option<Rc<Page>>,
    /// By the paths of [`Body::parts`]. Kept while a path has the same kind, so that a refresh loses nothing.
    parts: HashMap<String, Shown>,
    splits: HashMap<String, SplitState>,
    dragging: Option<Dragging>,
    focus: FocusHandle,
    /// The path that gets the focus once there is something to focus.
    awaited: Option<String>,
    _host: Subscription,
}

impl ExtView {
    pub fn new(
        frame: Entity<Frame>,
        ext: String,
        view: String,
        key: String,
        is_tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let host = frame.read(cx).ext_host.clone();
        Self::of_page(host, PageKey { ext, view, key }, is_tab, window, cx)
    }

    fn of_page(host: Entity<ExtHost>, key: PageKey, is_tab: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            _host: cx.observe_in(&host, window, |this, _, window, cx| {
                this.sync(window, cx);
                cx.notify();
            }),
            host,
            key,
            is_tab,
            page: None,
            parts: HashMap::new(),
            splits: HashMap::new(),
            dragging: None,
            focus: cx.focus_handle(),
            awaited: None,
        };
        this.sync(window, cx);
        this
    }

    pub fn set_target(&mut self, ext: String, view: String, key: String, window: &mut Window, cx: &mut Context<Self>) {
        let key = PageKey { ext, view, key };
        if self.key == key {
            return;
        }
        self.key = key;
        self.page = None;
        self.parts.clear();
        self.splits.clear();
        self.dragging = None;
        self.sync(window, cx);
        cx.notify();
    }

    /// Focuses the first part that takes keys, now or once it is there.
    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.awaited = Some(String::new());
        self.focus.focus(window, cx);
        self.give_focus(window, cx);
    }

    fn give_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) {
            self.awaited = None;
        }
        let (Some(path), Some(page)) = (&self.awaited, &self.page) else { return };
        let target = match page.body.part(path) {
            Some(Body::Split(_)) | None => {
                let paths = page.body.parts().into_iter().map(|(path, _)| path);
                paths.filter_map(|path| self.parts.get(&path)).find(|shown| !matches!(shown.view, PartView::Markdown(_)))
            }
            Some(_) => self.parts.get(path),
        };
        if let Some(target) = target {
            target.view.clone().focus(window, cx);
            self.awaited = None;
        }
    }

    fn part(&self, path: &str) -> Part {
        Part { host: self.host.clone(), key: self.key.clone(), path: path.to_owned() }
    }

    /// Takes the page the host has now.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let page = self.host.read(cx).page(&self.key.ext, &self.key.view, &self.key.key).page;
        if self.page.as_ref().map(Rc::as_ptr) == page.as_ref().map(Rc::as_ptr) {
            return;
        }
        self.page = page.clone();
        let bodies = page.as_ref().map(|page| page.body.parts()).unwrap_or_default();
        let mut last = std::mem::take(&mut self.parts);
        for (path, body) in bodies {
            let Some(page) = &page else { break };
            let shown = match last.remove(&path) {
                Some(shown) if shown.view.draws(body) => {
                    shown.view.set_page(page.clone(), window, cx);
                    Some(shown)
                }
                other => {
                    last.extend(other.map(|shown| (path.clone(), shown)));
                    PartView::new(body, self.part(&path), page.clone(), window, cx)
                        .map(|view| Shown { view, focus: cx.focus_handle() })
                }
            };
            self.parts.extend(shown.map(|shown| (path, shown)));
        }
        // The keys go on to what comes in the place of the part that had them.
        if let Some((path, _)) = last.into_iter().find(|(_, gone)| gone.focus.contains_focused(window, cx)) {
            self.focus.focus(window, cx);
            self.awaited = Some(path);
        }
        self.give_focus(window, cx);
    }

    // ---- dividers ----

    fn grab_divider(&mut self, path: &str, right: bool, share: f32, event: &MouseDownEvent, cx: &mut Context<Self>) {
        cx.stop_propagation();
        cx.notify();
        let Some(split) = self.splits.get_mut(path) else { return };
        if event.click_count == 2 {
            split.share = None;
            self.dragging = None;
            return;
        }
        let (at, length) = along(split.area.get(), event.position, right);
        self.dragging = Some(Dragging { path: path.to_owned(), right, grab: at - fit_share(share, length) * length });
    }

    fn drag_divider(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = &self.dragging else { return };
        if event.pressed_button != Some(MouseButton::Left) {
            return self.drop_divider(cx);
        }
        let Some(split) = self.splits.get_mut(&drag.path) else { return };
        let (at, length) = along(split.area.get(), event.position, drag.right);
        let share = Some(fit_share((at - drag.grab) / length.max(1.), length));
        if split.share != share {
            split.share = share;
            cx.notify();
        }
    }

    fn drop_divider(&mut self, cx: &mut Context<Self>) {
        if self.dragging.take().is_some() {
            cx.notify();
        }
    }

    /// Follows a dragged divider wherever the pointer is.
    fn divider_tracker(&self, right: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                window.set_window_cursor_style(if right { CursorStyle::ResizeColumn } else { CursorStyle::ResizeRow });
                let moved = this.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        moved.update(cx, |this, cx| this.drag_divider(event, cx));
                    }
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        this.update(cx, Self::drop_divider);
                    }
                });
            },
        )
        .absolute()
        .size_full()
    }

    fn render_split(&mut self, split: &Split, path: &str, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens(cx);
        // Side by side there is no room in the side bar.
        let right = self.is_tab && split.direction == Direction::Right;
        let state = self.splits.entry(path.to_owned()).or_default();
        let share = state.share.unwrap_or(split.size);
        let area = state.area.clone();
        let row = move || div().flex().when(!right, |d| d.flex_col()).size_full();
        let side = move |share: f32| {
            let side = div().flex_grow(share).flex_shrink_1().flex_basis(px(0.));
            if right { side.min_w(px(PART_MIN)).h_full() } else { side.min_h(px(PART_MIN)).w_full() }
        };
        let line = move || {
            let line = div().relative().flex_none().bg(t.border);
            if right { line.w(px(1.)).h_full() } else { line.h(px(1.)).w_full() }
        };
        let first = self.render_part(&split.first, format!("{path}0"), cx);
        let second = self.render_part(&split.second, format!("{path}1"), cx);

        let selector = format!("ext-divider-{path}");
        let grabbed = path.to_owned();
        let handle = div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .absolute()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event, _, cx| this.grab_divider(&grabbed, right, share, event, cx)),
            );
        let handle = if right {
            handle.left(px(-3.)).top_0().w(px(6.)).h_full().cursor_col_resize()
        } else {
            handle.top(px(-3.)).left_0().h(px(6.)).w_full().cursor_row_resize()
        };
        let dragged = self.dragging.as_ref().is_some_and(|drag| drag.path == path);
        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .child(canvas(move |bounds, _, _| area.set(bounds), |_, _, _, _| {}).absolute().size_full())
            .child(
                row()
                    .child(side(share).overflow_hidden().child(first))
                    .child(line())
                    .child(side(1. - share).overflow_hidden().child(second)),
            )
            // The same room once more, so that the handle lies above both parts.
            .child(
                row().absolute().top_0().left_0().child(side(share)).child(line().child(handle)).child(side(1. - share)),
            )
            .when(dragged, |d| d.child(self.divider_tracker(right, cx)))
            .into_any_element()
    }

    // ---- drawing ----

    fn render_failed(&self, error: &str, blocked: bool, cx: &mut Context<Self>) -> Div {
        let t = tokens(cx);
        let host = self.host.clone();
        let ext = self.key.ext.clone();
        let restart = Button::new("ext-view-restart")
            .debug_selector(|| "ext-view-restart".into())
            .xsmall()
            .label(t!("Restart"))
            .on_click(move |_, _, cx| host.update(cx, |host, cx| host.restart(&ext, cx)));
        let blocked_note = blocked.then(|| {
            div()
                .text_size(text(11.5))
                .text_color(t.muted)
                .child(t!("Automatic start is off because it kept stopping."))
        });
        div()
            .debug_selector(|| "ext-view-failed".into())
            .flex()
            .flex_col()
            .items_start()
            .gap(px(8.))
            .p(px(12.))
            .child(div().text_size(text(12.)).text_color(t.danger).child(error.to_owned()))
            .children(blocked_note)
            .child(restart)
    }

    fn render_banner(&self, banner: &Banner, cx: &App) -> impl IntoElement + use<> {
        let t = tokens(cx);
        let color = if banner.tone == Tone::Normal { t.text_2 } else { tone_color(banner.tone, t) };
        let button = banner.button.as_ref().map(|button| said_button("ext-banner-btn", button, self.part(""), "banner", cx));
        div()
            .debug_selector(|| "ext-view-banner".into())
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .py(px(8.))
            .border_b_1()
            .border_color(t.border)
            .bg(t.surface_2)
            .child(
                div()
                    .id("ext-view-banner-text")
                    .role(if banner.tone == Tone::Danger { Role::Alert } else { Role::Status })
                    .aria_label(banner.text.clone())
                    .flex_1()
                    .min_w_0()
                    .max_h(px(160.))
                    .overflow_y_scroll()
                    .text_size(text(12.))
                    .text_color(color)
                    .child(banner.text.clone()),
            )
            .children(button.map(|button| div().flex_none().child(button)))
    }

    fn render_part(&mut self, body: &Body, path: String, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens(cx);
        let middle = || div().flex().flex_col().size_full().items_center().justify_center().gap(px(10.)).p(px(16.)).text_center();
        match body {
            Body::Split(split) => self.render_split(split, &path, cx),
            Body::Message { text, tone, button } => {
                let color = if *tone == Tone::Normal { t.muted } else { tone_color(*tone, t) };
                let button = button.as_ref().map(|button| said_button("ext-msg-btn", button, self.part(&path), "button", cx));
                middle()
                    .id(SharedString::from(format!("ext-part-{path}")))
                    .debug_selector(|| "ext-view-message".into())
                    .child(empty_page(text.clone(), t).text_color(color))
                    .children(button)
                    .into_any_element()
            }
            Body::Loading { text } => middle()
                .debug_selector(|| "ext-view-loading".into())
                .child(Spinner::new().small())
                .child(empty_page(text.clone().unwrap_or_else(|| t!("Loading…").into()), t))
                .into_any_element(),
            _ => match self.parts.get(&path) {
                Some(shown) => div()
                    .id(SharedString::from(format!("ext-part-{path}")))
                    .track_focus(&shown.focus)
                    .size_full()
                    .child(shown.view.element())
                    .into_any_element(),
                None => middle()
                    .debug_selector(|| "ext-view-unknown".into())
                    .child(empty_page(baton_i18n::text(UNKNOWN_BODY_TEXT), t))
                    .into_any_element(),
            },
        }
    }

    fn render_body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens(cx);
        let PageKey { ext, view, key } = self.key.clone();
        let (state, blocked, snap) = {
            let host = self.host.read(cx);
            (host.state(&ext), host.auto_start_blocked(&ext), host.page(&ext, &view, &key))
        };

        if let ExtState::Failed(error) = state {
            return self.render_failed(&error, blocked, cx).into_any_element();
        }

        let Some(page) = self.page.clone() else {
            if let Some(err) = snap.error {
                let host = self.host.clone();
                let retry = Button::new("ext-page-retry")
                    .debug_selector(|| "ext-page-retry".into())
                    .xsmall()
                    .label(t!("Try again"))
                    .on_click(move |_, _, cx| host.update(cx, |host, cx| host.retry_page(&ext, &view, &key, cx)));
                return div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(8.))
                    .p(px(12.))
                    .child(div().text_size(text(12.)).text_color(t.danger).child(err))
                    .child(retry)
                    .into_any_element();
            }
            if snap.loading || matches!(state, ExtState::Starting) {
                return note(t!("Loading…"), t.muted).into_any_element();
            }
            return empty_page(t!("No content to show."), t).flex_1().size_full().p(px(16.)).into_any_element();
        };

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .children(snap.error.map(|err| note(err, t.danger)))
            .children(page.banner.as_ref().map(|banner| self.render_banner(banner, cx)))
            .child(div().flex_1().min_h_0().child(self.render_part(&page.body, String::new(), cx)))
            .into_any_element()
    }
}

/// How far `position` is along a split's `area`, and how long that is.
fn along(area: Bounds<Pixels>, position: Point<Pixels>, right: bool) -> (f32, f32) {
    let (at, length) = if right {
        (position.x - area.origin.x, area.size.width)
    } else {
        (position.y - area.origin.y, area.size.height)
    };
    (at.into(), length.into())
}

/// The button of a message or a banner.
fn said_button(id: &'static str, button: &ExtButton, part: Part, place: &'static str, cx: &App) -> Button {
    let invoke = button.invoke.clone();
    let element = Button::new(id)
        .debug_selector(move || id.into())
        .xsmall()
        .label(button.label.clone())
        .disabled(button.disabled || part.runs(place, cx))
        .on_click(move |_, _, cx| part.run(place, &invoke, cx));
    if button.danger { element.danger() } else { element.primary() }
}

impl Focusable for ExtView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ExtView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens(cx);
        let bg = if self.is_tab { t.bg } else { t.sidebar };
        let PageKey { ext, view, key } = &self.key;

        let tab_head = self.is_tab.then(|| {
            head_row(t)
                .px(px(12.))
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(text(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_2)
                        .child(self.host.read(cx).tab_title(ext, view, key)),
                )
                .child(toolbar_buttons(self.part(""), cx))
        });

        div()
            .id(SharedString::from(format!("ext-view-{ext}-{view}-{key}")))
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .size_full()
            .bg(bg)
            .text_color(t.text)
            .when(!self.is_tab, |d| d.rounded_b(px(9.)))
            .children(tab_head)
            .child(self.render_body(cx))
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::{
        ext_host::tests::{FakeExtApi, shown_part},
        shell_menu::ShellAssets,
    };
    use gpui_component::Root;
    use serde_json::{Value, json};
    use std::{
        prelude::v1::test,
        time::{Duration, Instant},
    };

    struct Holder(AnyView);

    impl Render for Holder {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    /// A window of 600 x 400 with just the view.
    pub fn open<V: Render>(
        cx: &mut TestAppContext,
        build: impl FnOnce(&mut Window, &mut Context<V>) -> V + 'static,
    ) -> (Entity<V>, &mut VisualTestContext) {
        cx.update(gpui_component::init);
        cx.update(bind_keys);
        let made = Rc::new(Cell::new(None));
        let given = made.clone();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|cx| build(window, cx));
            given.set(Some(view.clone()));
            Root::new(cx.new(|_| Holder(view.into())), window, cx)
        });
        cx.simulate_resize(size(px(600.), px(400.)));
        cx.run_until_parked();
        (made.take().unwrap(), cx)
    }

    /// The extension sends `page` instead of the one that is shown.
    pub fn send_again(part: &Part, api: &FakeExtApi, page: Value, cx: &mut VisualTestContext) {
        let call = api.call_count();
        let now = Instant::now() + Duration::from_secs(60 * call as u64);
        part.host.update(cx, |host, cx| {
            host.set_clock(Rc::new(move || now));
            host.retry_page(&part.key.ext, &part.key.view, &part.key.key, cx);
        });
        cx.run_until_parked();
        assert_eq!(api.call_count(), call + 1, "the page wasn't asked for");
        api.resolve_call(call, Ok(page));
        cx.run_until_parked();
    }

    impl ExtView {
        pub fn form_of(&self, path: &str) -> Option<Entity<ExtForm>> {
            match &self.parts.get(path)?.view {
                PartView::Form(form) => Some(form.clone()),
                _ => None,
            }
        }
    }

    impl ExtView {
        pub fn code_of(&self, path: &str) -> Entity<ExtCode> {
            match &self.parts[path].view {
                PartView::Code(code) => code.clone(),
                _ => panic!("no code at {path}"),
            }
        }
    }

    pub fn bounds(selector: &'static str, cx: &mut VisualTestContext) -> Bounds<Pixels> {
        cx.run_until_parked();
        cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn"))
    }

    pub fn click(selector: &'static str, cx: &mut VisualTestContext) {
        let place = bounds(selector, cx).center();
        cx.simulate_click(place, Modifiers::default());
        cx.run_until_parked();
    }

    pub fn open_page(
        page: Value,
        is_tab: bool,
        cx: &mut TestAppContext,
    ) -> (Entity<ExtView>, Part, Rc<FakeExtApi>, &mut VisualTestContext) {
        let (part, _, api) = shown_part(page, "", cx);
        let (host, key) = (part.host.clone(), part.key.clone());
        let (view, cx) = open(cx, move |window, cx| ExtView::of_page(host, key, is_tab, window, cx));
        (view, part, api, cx)
    }

    fn form(id: &str, value: &str) -> Value {
        json!({ "type": "form", "fields": [{ "type": "text", "id": id, "value": value }] })
    }

    #[test]
    fn icon_table_is_sorted_unique_and_every_name_resolves_to_a_shipped_svg() {
        let mut prev: Option<&str> = None;
        for &(name, expected) in ICONS {
            if let Some(p) = prev {
                assert!(p < name, "ICONS must be strictly sorted: {p} >= {name}");
            }
            prev = Some(name);
            let resolved = icon_by_name(Some(name));
            assert_eq!(resolved, expected, "lookup failed for {name}");
            let asset = ShellAssets.load(&resolved.path()).expect("load should not error");
            assert!(asset.is_some(), "ShellAssets missing SVG for {name} ({})", resolved.path());
        }
        let typed = baton_ext::template::TYPES.lines().filter_map(|line| line.strip_prefix("  | \"")?.strip_suffix('"'));
        assert!(typed.eq(icon_names()), "the icon names in baton.d.ts must be those of ICONS, in the same order");
        assert_eq!(icon_by_name(Some("list-checks")), IconName::ListChecks);
        assert_eq!(icon_by_name(Some("no-such-icon")), IconName::Blocks);
        assert_eq!(icon_by_name(None), IconName::Blocks);
    }

    #[gpui::test]
    fn a_split_keeps_its_parts_over_a_refresh_and_exchanges_other_kinds(cx: &mut TestAppContext) {
        let page = |url: &str, second: Value| {
            json!({ "body": { "type": "split", "first": form("url", url), "second": second } })
        };
        let list = json!({ "type": "list", "rows": [{ "id": "1", "title": "a", "command": { "command": "row" } }] });
        let (view, part, api, cx) = open_page(page("", list.clone()), true, cx);
        let ids = |cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| {
                ["0", "1"].map(|path| view.parts.get(path).map(|shown| each_view!(&shown.view, view => view.entity_id())))
            })
        };
        let first = ids(cx);
        assert!(first[0].is_some() && first[1].is_some());

        view.update_in(cx, |view, window, cx| view.focus(window, cx));
        cx.simulate_input("ab");
        cx.simulate_keystrokes("left");
        send_again(&part, &api, page("", list.clone()), cx);
        assert_eq!(ids(cx), first);
        cx.simulate_input("x");
        assert_eq!(part.host.read_with(cx, |host, _| host.value(&part.key, "url").cloned()), Some(json!("axb")));

        click("ext-row-1", cx);
        assert_eq!(api.commands(), [("row".into(), Value::Null, json!({ "url": "axb" }))]);

        // The list had the focus, and gets it back when it returns.
        send_again(&part, &api, page("", json!({ "type": "loading" })), cx);
        assert_eq!((ids(cx)[0], ids(cx)[1]), (first[0], None));
        assert!(cx.debug_bounds("ext-view-loading").is_some());
        send_again(&part, &api, page("", list), cx);
        assert_ne!(ids(cx)[1], first[1]);
        cx.simulate_keystrokes("down enter");
        assert_eq!(api.commands().len(), 1, "the first run hasn't ended");
        view.read_with(cx, |view, _| assert!(view.awaited.is_none()));
        let in_list = view.update_in(cx, |view, window, cx| view.parts["1"].focus.contains_focused(window, cx));
        assert!(in_list);
    }

    #[gpui::test]
    fn the_divider_can_be_dragged_and_reset(cx: &mut TestAppContext) {
        let page = json!({ "body": { "type": "split", "direction": "right", "size": 0.25,
            "first": { "type": "message", "text": "a" }, "second": form("url", "") } });
        let (_, part, api, cx) = open_page(page.clone(), true, cx);
        let at = |cx: &mut VisualTestContext| f32::from(bounds("ext-divider-", cx).center().x).round();
        assert_eq!(at(cx), 150.);
        let drag = |to: f32, cx: &mut VisualTestContext| {
            let from = bounds("ext-divider-", cx).center();
            cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
            cx.run_until_parked();
            cx.simulate_mouse_move(point(px(to), from.y), MouseButton::Left, Modifiers::default());
            cx.simulate_mouse_up(point(px(to), from.y), MouseButton::Left, Modifiers::default());
            cx.run_until_parked();
        };
        drag(400., cx);
        assert_eq!(at(cx), 400.);
        assert_eq!(f32::from(bounds("ext-view-message", cx).size.width).round(), 400.);
        send_again(&part, &api, page, cx);
        assert_eq!(at(cx), 400.);
        drag(5., cx);
        assert_eq!(at(cx), 60.);
        let place = bounds("ext-divider-", cx).center();
        for click_count in 1..=2 {
            let (button, modifiers) = (MouseButton::Left, Modifiers::default());
            cx.simulate_event(MouseDownEvent { button, position: place, modifiers, click_count, first_mouse: false });
            cx.simulate_event(MouseUpEvent { button, position: place, modifiers, click_count });
        }
        assert_eq!(at(cx), 150.);
    }

    #[gpui::test]
    fn the_side_bar_puts_parts_below_each_other_and_a_banner_above(cx: &mut TestAppContext) {
        let page = json!({
            "banner": { "text": "연결하지 못했어요.\n다시 해 주세요.", "tone": "danger", "button": { "label": "다시", "command": "retry" } },
            "body": { "type": "split", "direction": "right",
                "first": { "type": "message", "text": "a", "button": { "label": "b", "command": "said" } },
                "second": { "type": "split", "first": form("url", "typed"), "second": { "type": "chart" } } },
        });
        let (_, _, api, cx) = open_page(page, false, cx);
        let (message, field) = (bounds("ext-view-message", cx), bounds("ext-field-url", cx));
        assert_eq!(message.size.width, px(600.));
        assert!(bounds("ext-view-banner", cx).bottom() <= message.top() && message.bottom() < field.top());
        assert!(cx.debug_bounds("ext-view-unknown").is_some());
        click("ext-banner-btn", cx);
        click("ext-msg-btn", cx);
        let values = json!({ "url": "typed" });
        assert_eq!(api.commands(), [("retry".into(), Value::Null, values.clone()), ("said".into(), Value::Null, values)]);
    }

    #[gpui::test]
    fn commands_of_any_part_get_the_selections_of_all_codes(cx: &mut TestAppContext) {
        let code = |id: &str| json!({ "type": "code", "id": id, "text": "abcdef" });
        let buttons = json!({ "type": "form", "fields": [], "buttons": [{ "label": "Run", "command": "run" }] });
        let codes = json!({ "type": "split", "first": code("one"), "second": code("two") });
        let page = json!({ "body": { "type": "split", "first": codes, "second": buttons } });
        let (view, part, api, cx) = open_page(page, true, cx);
        for (path, range) in [("00", 1..3), ("01", 4..4)] {
            let code = view.read_with(cx, |view, _| view.code_of(path));
            code.update(cx, |code, cx| code.editor().update(cx, |editor, cx| editor.set_selected_range(range, cx)));
        }
        let form = Part { path: "1".into(), ..part };
        let button = view.read_with(cx, |view, _| match form.body(view.page.as_ref().unwrap()) {
            Some(Body::Form(form)) => form.buttons[0].invoke.clone(),
            _ => panic!("no form"),
        });
        cx.update(|_, cx| form.run("button:0", &button, cx));
        let selected = json!({ "one": { "start": 1, "end": 3, "cursor": 3 }, "two": { "start": 4, "end": 4, "cursor": 4 } });
        assert_eq!(api.selections(), [selected]);
    }

    #[gpui::test]
    fn the_toolbar_of_the_side_bar_gives_the_values(cx: &mut TestAppContext) {
        struct Head(Part);
        impl Render for Head {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div().debug_selector(|| "head".into()).flex().child(toolbar_buttons(self.0.clone(), cx))
            }
        }
        let toolbar = json!([{ "label": "보내기", "icon": "play", "command": "send", "args": 7 }]);
        let (part, _, api) = shown_part(json!({ "toolbar": toolbar, "body": form("url", "a") }), "", cx);
        part.host.update(cx, |host, _| host.set_value(&part.key, "url", "typed".into()));
        let (_, cx) = open(cx, move |_, _| Head(part));
        let place = bounds("head", cx).origin + point(px(11.), px(11.));
        cx.simulate_click(place, Modifiers::default());
        cx.run_until_parked();
        assert_eq!(api.commands(), [("send".into(), json!(7), json!({ "url": "typed" }))]);
    }
}
