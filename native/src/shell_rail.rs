//! The left bar: side views, the folder's conversations as icons, and the app's menu. Follows `ProActivityBar`.

use std::collections::{BTreeMap, HashSet};

use baton_model::{
    AppState, Session,
    task_labels::{TaskTone, member_names, task_label, task_tone},
};
use gpui::{prelude::*, *};
use gpui_component::{
    Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem},
    popover::{Popover, PopoverState},
};
use gpui_kit_assets::IconName;

use crate::{
    composer_menu,
    ext_view::icon_by_name,
    notices::{self, InstalledNotices, Notice, Notices, Target, Tone},
    settings::{self, OpenSettings, SettingsTab},
    shell_frame::{Frame, ShowNotifications, SideView},
    shell_menu::{agent_menu, confirm_delete, folder_menu, folder_waits, icon_button, side_label},
    shell_tabs::{parent_key, waiting_keys},
    theme::{Tokens, text, tokens},
    windows,
};

pub const WIDTH: Pixels = px(48.);
/// How many finished tasks a lead lists before "Show N earlier tasks".
const RECENT_DONE: usize = 10;

#[derive(Clone)]
struct DragSide {
    view: SideView,
    icon: IconName,
    /// Position of the dragged icon in the bar, to pick top vs bottom drop line.
    index: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SideEntry {
    view: SideView,
    icon: IconName,
    label: SharedString,
}

struct DragSideGhost {
    icon: IconName,
}

impl Render for DragSideGhost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens(cx);
        div()
            .flex()
            .items_center()
            .justify_center()
            .size(px(34.))
            .rounded(px(9.))
            .border_1()
            .border_color(t.border)
            .bg(t.surface)
            .shadow_md()
            .text_color(t.text)
            .child(Icon::new(self.icon).size(px(18.)))
    }
}

fn builtin_icon(view: &SideView) -> IconName {
    match view {
        SideView::Files => IconName::Folder,
        SideView::Search => IconName::Search,
        SideView::Git => IconName::GitBranch,
        SideView::History => IconName::Clock,
        SideView::Extensions | SideView::Extension(_) => IconName::Blocks,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fold {
    /// All finished tasks of a lead.
    Done,
    /// The finished tasks beyond the most recent ones.
    Older,
}

#[derive(Clone, Debug, PartialEq)]
enum Row {
    Chat { key: String, tip: String, lead: bool, active: bool, badge: Option<TaskTone> },
    Task { key: String, tip: String, tone: TaskTone, active: bool, finished: bool },
    /// `back_to_lead`: folding hides the conversation on screen, so its lead is shown instead.
    Toggle { lead: String, fold: Fold, tip: String, open: bool, back_to_lead: bool },
}

/// Which folds the user opened, by lead.
type Unfolded = HashSet<(String, Fold)>;

impl std::hash::Hash for Fold {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        (*self as u8).hash(state);
    }
}

struct TaskView {
    tip: String,
    tone: TaskTone,
    in_play: bool,
}

/// Follows `taskTone`, `taskLabel` and `splitTasks` of the React app.
fn task_view(state: &AppState, lead: &Session, child: &Session, waiting: bool) -> TaskView {
    let task = child.parent.as_ref().and_then(|parent| lead.tasks.iter().find(|task| task.id == parent.task_id));
    let team = lead.lead.as_ref().map(|lead| lead.team_id.as_str());
    // Names are only needed for a task that moved.
    let names = match task {
        Some(task) if !task.reassigned.is_empty() => member_names(&state.teams, &lead.tasks, team),
        _ => BTreeMap::new(),
    };
    TaskView {
        tip: task_label(&child.title, task, waiting, &names),
        tone: task_tone(task, child.busy, waiting),
        in_play: waiting || child.busy || task.is_some_and(|task| task.status.is_active() || task.can_review()),
    }
}

/// The folder's conversations, newest first, each lead followed by its tasks.
fn rows(state: &AppState, folder: Option<&str>, shown: Option<&str>, unfolded: &Unfolded) -> Vec<Row> {
    let Some(folder) = folder else { return Vec::new() };
    let waiting = waiting_keys(state);
    let lead_of = |s: &Session| parent_key(s).and_then(|key| state.session(key)).is_some();
    let mut chats: Vec<_> = state.sessions.iter().filter(|s| s.cwd == folder && !s.draft && !lead_of(s)).collect();
    chats.sort_by_key(|s| std::cmp::Reverse(s.updated_at));

    let mut rows = Vec::new();
    for chat in chats {
        let lead = chat.lead.is_some();
        rows.push(Row::Chat {
            key: chat.key.clone(),
            tip: if lead { t!("{title} · lead", title = chat.title) } else { chat.title.clone() },
            lead,
            active: shown == Some(&chat.key),
            badge: if waiting.contains(&chat.key) { Some(TaskTone::Wait) } else { chat.busy.then_some(TaskTone::Run) },
        });

        let mut tasks: Vec<_> = state.sessions.iter().filter(|s| parent_key(s) == Some(&chat.key)).collect();
        tasks.sort_by_key(|s| s.created_at);
        let tasks = tasks.into_iter().map(|s| (s, task_view(state, chat, s, waiting.contains(&s.key))));
        let (active, finished): (Vec<_>, Vec<_>) = tasks.partition(|(_, view)| view.in_play);
        let row = |(s, view): &(&Session, TaskView), finished| Row::Task {
            key: s.key.clone(),
            tip: view.tip.clone(),
            tone: view.tone,
            active: shown == Some(&s.key),
            finished,
        };
        rows.extend(active.iter().map(|task| row(task, false)));
        if finished.is_empty() {
            continue;
        }

        let holds_shown = |tasks: &[(&Session, TaskView)]| tasks.iter().any(|(s, _)| shown == Some(&s.key));
        let is_unfolded = |fold| unfolded.contains(&(chat.key.clone(), fold));
        let back_to_lead = holds_shown(&finished);
        let open = is_unfolded(Fold::Done) || back_to_lead;
        let tip = if open {
            tn!(finished.len(), "Hide {n} finished task", "Hide {n} finished tasks")
        } else {
            tn!(finished.len(), "Show {n} finished task", "Show {n} finished tasks")
        };
        rows.push(Row::Toggle { lead: chat.key.clone(), fold: Fold::Done, tip, open, back_to_lead });
        if !open {
            continue;
        }
        let older = finished.len().saturating_sub(RECENT_DONE);
        let back_to_lead = holds_shown(&finished[..older]);
        let open = is_unfolded(Fold::Older) || back_to_lead;
        rows.extend(finished[if open { 0 } else { older }..].iter().map(|task| row(task, true)));
        if older > 0 {
            let tip = if open { t!("Hide earlier tasks").to_owned() } else { tn!(older, "Show {n} earlier task", "Show {n} earlier tasks") };
            rows.push(Row::Toggle { lead: chat.key.clone(), fold: Fold::Older, tip, open, back_to_lead });
        }
    }
    rows
}

pub struct Rail {
    frame: Entity<Frame>,
    rows: Vec<Row>,
    has_folder: bool,
    /// A conversation in another folder waits for an answer.
    others_wait: bool,
    side: Option<SideView>,
    side_entries: Vec<SideEntry>,
    unfolded: Unfolded,
    /// The row under the pointer, whose name is shown beside it.
    hovered: Option<usize>,
    unread: usize,
    notices_open: bool,
    _notices_sub: Option<Subscription>,
    #[cfg(test)]
    pub renders: usize,
    _subscriptions: [Subscription; 3],
}

impl Rail {
    pub fn new(frame: Entity<Frame>, cx: &mut Context<Self>) -> Self {
        let subscriptions = [
            cx.observe(&frame, |this, _, cx| this.refresh(cx)),
            cx.subscribe(&frame, |this, _, _: &ShowNotifications, cx| this.open_notices(cx)),
            cx.observe_global::<InstalledNotices>(|this, cx| this.watch_notices(cx)),
        ];
        let mut this = Self {
            frame,
            rows: Vec::new(),
            has_folder: false,
            others_wait: false,
            side: None,
            side_entries: Vec::new(),
            unfolded: Unfolded::new(),
            hovered: None,
            unread: 0,
            notices_open: false,
            _notices_sub: None,
            #[cfg(test)]
            renders: 0,
            _subscriptions: subscriptions,
        };
        this.watch_notices(cx);
        this.refresh(cx);
        this
    }

    fn watch_notices(&mut self, cx: &mut Context<Self>) {
        self._notices_sub = notices::global(cx).map(|entity| {
            cx.observe(&entity, |this, _, cx| this.refresh_notices(cx))
        });
        self.refresh_notices(cx);
    }

    fn refresh_notices(&mut self, cx: &mut Context<Self>) {
        let unread = notices::global(cx).map_or(0, |n| n.read(cx).unread());
        if self.notices_open || unread != self.unread {
            self.unread = unread;
            cx.notify();
        }
    }

    fn open_notices(&mut self, cx: &mut Context<Self>) {
        if !self.notices_open {
            self.notices_open = true;
            cx.notify();
        }
    }

    fn on_notices_open_change(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.notices_open == open {
            return;
        }
        self.notices_open = open;
        if !open
            && let Some(entity) = notices::global(cx)
        {
            entity.update(cx, Notices::mark_all_read);
        }
        self.unread = notices::global(cx).map_or(0, |n| n.read(cx).unread());
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let frame = self.frame.read(cx);
        let state = &frame.store.read(cx).state;
        let folder = frame.open_folder(cx);
        let rows = rows(state, folder, frame.tabs.shown(state), &self.unfolded);
        let has_folder = folder.is_some();
        let others = state.workspaces.iter().filter(|path| folder != Some(path));
        let others_wait = others.into_iter().any(|path| folder_waits(path, state));
        let side = frame.side.clone();
        let host = frame.ext_host.read(cx);
        let side_entries: Vec<SideEntry> = frame
            .visible_side_views(cx)
            .into_iter()
            .map(|view| match &view {
                SideView::Extension(id) => {
                    let spec = host.view_spec(&id.ext, &id.view);
                    let icon = icon_by_name(spec.and_then(|s| s.icon.as_deref()));
                    let label = spec.map_or_else(|| id.view.to_string(), |s| s.title.clone());
                    SideEntry { view, icon, label: label.into() }
                }
                _ => SideEntry {
                    icon: builtin_icon(&view),
                    label: side_label(&view).into(),
                    view,
                },
            })
            .collect();
        if (&rows, has_folder, others_wait, &side, &side_entries)
            != (&self.rows, self.has_folder, self.others_wait, &self.side, &self.side_entries)
        {
            if rows.len() != self.rows.len() {
                self.hovered = None;
            }
            (self.rows, self.has_folder, self.others_wait, self.side, self.side_entries) =
                (rows, has_folder, others_wait, side, side_entries);
            cx.notify();
        }
    }

    fn toggle(&mut self, lead: &str, fold: Fold, open: bool, back_to_lead: bool, cx: &mut Context<Self>) {
        let entry = (lead.to_owned(), fold);
        if open {
            self.unfolded.remove(&entry);
            if back_to_lead {
                self.frame.update(cx, |frame, cx| frame.open(lead, cx));
            }
        } else {
            self.unfolded.insert(entry);
        }
        self.refresh(cx);
    }

    fn side_button(&self, index: usize, entry: &SideEntry, cx: &App) -> impl IntoElement + use<> {
        let view = entry.view.clone();
        let icon = entry.icon;
        let (t, frame, drop_frame, shown) = (tokens(cx), self.frame.clone(), self.frame.clone(), self.side.as_ref() == Some(&view));
        let id: SharedString = match &view {
            SideView::Files => "side-files".into(),
            SideView::Search => "side-search".into(),
            SideView::Git => "side-git".into(),
            SideView::History => "side-history".into(),
            SideView::Extensions => "side-extensions".into(),
            SideView::Extension(id) => format!("side-ext-{}-{}", id.ext, id.view).into(),
        };
        let click_view = view.clone();
        let drag_view = view.clone();
        let can_drop_view = view.clone();
        let drop_view = view.clone();
        let over_view = view.clone();
        let is_files = view == SideView::Files;
        icon_button(id, icon, 18., 34., cx)
            .relative()
            .rounded(px(9.))
            .cursor_pointer()
            .named(entry.label.clone())
            .aria_selected(shown)
            .when(shown, |d| d.bg(t.surface_3).text_color(t.text).border_1().border_color(t.border))
            .when(is_files && self.others_wait, |d| d.child(others_wait_mark(t)))
            .on_click(move |_, _, cx| frame.update(cx, |frame, cx| frame.show_side(click_view.clone(), cx)))
            .on_drag(DragSide { view: drag_view, icon, index }, |drag, _, _, cx| {
                cx.new(|_| DragSideGhost { icon: drag.icon })
            })
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(-2.))
                    .bottom(px(-2.))
                    .can_drop(move |value, _, _| value.downcast_ref::<DragSide>().is_some_and(|drag| drag.view != can_drop_view))
                    .on_drop(move |drag: &DragSide, _, cx| {
                        if drag.view != drop_view {
                            cx.stop_propagation();
                            drop_frame.update(cx, |frame, cx| frame.move_side(drag.view.clone(), drop_view.clone(), cx));
                        }
                    })
                    .drag_over::<DragSide>(move |style, drag, _, _| {
                        if drag.view != over_view {
                            if drag.index < index {
                                style.border_b_2().border_color(t.accent)
                            } else {
                                style.border_t_2().border_color(t.accent)
                            }
                        } else {
                            style
                        }
                    }),
            )
    }

    fn row(&self, at: usize, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens(cx);
        let base = |height: f32, tip: &str, hover_text: Option<Rgba>| {
            div()
                .id(("row", at))
                .aria_label(tip.to_owned())
                .relative()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .w(px(30.))
                .h(px(height))
                .cursor_pointer()
                .hover(move |style| {
                    let style = style.bg(t.hover);
                    match hover_text {
                        Some(color) => style.text_color(color),
                        None => style,
                    }
                })
                .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                    if *over || this.hovered == Some(at) {
                        this.hovered = over.then_some(at);
                        cx.notify();
                    }
                }))
                // A menu or another conversation follows; the name would only be in the way.
                .on_any_mouse_down(cx.listener(move |this, _, _, cx| {
                    this.hovered = None;
                    cx.notify();
                }))
                .when(self.hovered == Some(at), |d| d.child(row_name(tip, t)))
        };
        let open = |key: &str| {
            let (frame, key) = (self.frame.clone(), key.to_owned());
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| frame.update(cx, |frame, cx| frame.open(&key, cx))
        };
        match row {
            Row::Chat { key, tip, lead, active, badge } => {
                let (frame, delete_key) = (self.frame.clone(), key.clone());
                let selector = format!("chat-{key}");
                let icon = if *lead { IconName::Workflow } else { IconName::MessageSquare };
                let hover_text = (!*lead && !*active).then_some(t.text);
                base(28., tip, hover_text)
                    .debug_selector(move || selector)
                    .rounded(px(8.))
                    .when(*active, |d| d.bg(t.surface_3))
                    .when(*lead, |d| d.text_color(t.brand))
                    .when(!*lead && *active, |d| d.text_color(t.text))
                    .when(!*lead && !*active, |d| d.text_color(t.muted))
                    .on_click(open(key))
                    .child(Icon::new(icon).size(px(15.)))
                    .children(badge.map(|tone| mark(tone, t).top(px(1.)).right(px(1.))))
                    .context_menu(move |menu, _, _| {
                        let (frame, key) = (frame.clone(), delete_key.clone());
                        menu.item(PopupMenuItem::new(t!("Delete chat…")).danger().on_click(move |_, window, cx| {
                            confirm_delete(&frame, key.clone(), window, cx);
                        }))
                    })
                    .occlude(true)
                    .into_any_element()
            }
            Row::Task { key, tip, tone, active, finished } => base(18., tip, None)
                .rounded(px(6.))
                .when(*active, |d| d.bg(t.hover))
                .on_click(open(key))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(13.))
                        .rounded_full()
                        .when(*finished, |d| d.opacity(0.45))
                        .when(*tone == TaskTone::Run, |d| d.bg(t.accent_soft))
                        .child(div().size(px(7.)).rounded_full().bg(tone_color(*tone, t))),
                )
                .into_any_element(),
            Row::Toggle { lead, fold, tip, open, back_to_lead } => {
                let icon = match (fold, open) {
                    (Fold::Older, _) => IconName::Ellipsis,
                    (Fold::Done, true) => IconName::ChevronUp,
                    (Fold::Done, false) => IconName::ChevronDown,
                };
                let (lead, fold, open, back_to_lead) = (lead.clone(), *fold, *open, *back_to_lead);
                base(16., tip, None)
                    .rounded(px(6.))
                    .text_color(t.muted)
                    .aria_expanded(open)
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(&lead, fold, open, back_to_lead, cx)))
                    .child(Icon::new(icon).size(px(13.)))
                    .into_any_element()
            }
        }
    }
}

fn tone_color(tone: TaskTone, t: Tokens) -> Rgba {
    match tone {
        TaskTone::Run => t.accent,
        TaskTone::Wait => t.warn,
        TaskTone::Done => t.ok,
        TaskTone::Fail => t.danger,
        TaskTone::Warn => t.warn,
        TaskTone::Lock | TaskTone::Idle => t.muted,
    }
}

/// The dot in a button's corner, set off by a ring in the bar's colour.
fn mark(tone: TaskTone, t: Tokens) -> Div {
    div().absolute().size(px(8.)).rounded_full().border_2().border_color(t.bg).bg(tone_color(tone, t))
}

/// On the folder icon: a conversation in another folder waits for an answer.
fn others_wait_mark(t: Tokens) -> Div {
    mark(TaskTone::Wait, t).top(px(4.)).right(px(4.))
}

/// The name of a row, right of it and above everything else: the bar scrolls and would clip it.
fn row_name(text: &str, t: Tokens) -> impl IntoElement {
    let name = div()
        .max_w(px(320.))
        .px(px(9.))
        .py(px(5.))
        .border_1()
        .border_color(t.border)
        .rounded(px(8.))
        .bg(t.surface)
        .shadow_md()
        .text_size(crate::theme::text(12.5))
        .line_height(relative(1.4))
        .text_color(t.text)
        .whitespace_nowrap()
        .truncate()
        .child(text.to_owned());
    div().absolute().left(px(38.)).top_0().h_full().flex().items_center().child(deferred(name))
}

impl Render for Rail {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.renders += 1;
        }
        let t = tokens(cx);
        let (folders, new_chat, agents) = (self.frame.clone(), self.frame.clone(), self.frame.clone());
        // Without a folder only the extensions can be shown; other folders may still be on the list.
        let pick_folder = (!self.has_folder).then(|| {
            icon_button("folders", IconName::Folder, 18., 34., cx)
                .relative()
                .rounded(px(9.))
                .cursor_pointer()
                .named(t!("Folder"))
                .when(self.others_wait, |d| d.child(others_wait_mark(t)))
                .dropdown_menu(move |menu, window, cx| folder_menu(&folders, menu.min_w(px(220.)), window, cx))
        });
        let sides: Vec<_> = self
            .side_entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| self.has_folder || entry.view == SideView::Extensions)
            .map(|(index, entry)| self.side_button(index, entry, cx))
            .collect();
        let rows: Vec<_> = self.rows.iter().enumerate().map(|(at, row)| self.row(at, row, cx)).collect();
        let add_chat = self.has_folder.then(|| {
            div().flex_none().child(
                icon_button("new-chat", IconName::Plus, 15., 28., cx)
                    .w(px(30.))
                    .cursor_pointer()
                    .named(t!("New chat (right-click to choose an agent)"))
                    .on_click(move |_, _, cx| new_chat.update(cx, |frame, cx| frame.new_chat(None, cx)))
                    .context_menu(move |menu, _, cx| agent_menu(&agents, menu, cx))
                    .occlude(true),
            )
        });
        let bell = icon_button("notifications", IconName::Bell, 18., 34., cx)
            .relative()
            .rounded(px(9.))
            .cursor_pointer()
            .named(t!("Notifications"))
            .when(self.unread > 0 && !self.notices_open, |d| d.child(unread_badge(self.unread, t)));
        let popover_frame = self.frame.clone();
        let notices_button = Popover::new("notifications-popover")
            .anchor(Anchor::LeftCenter)
            .offset(px(10.))
            .appearance(false)
            .open(self.notices_open)
            .on_open_change(cx.listener(|this, open: &bool, _, cx| this.on_notices_open_change(*open, cx)))
            .trigger(bell)
            .content(move |_, window, cx| notifications_card(&popover_frame, window, cx));
        let app_button = icon_button("app-menu", IconName::Settings, 18., 34., cx)
            .rounded(px(9.))
            .cursor_pointer()
            .named(t!("Settings"))
            .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenSettings), cx));
        let column = || div().flex().flex_col().items_center();
        column()
            .size_full()
            .pt(px(2.))
            .pb(px(6.))
            .child(
                column()
                    .id("rail-sides")
                    .flex_initial()
                    .min_h_0()
                    .w_full()
                    .gap(px(4.))
                    .overflow_y_scroll()
                    .children(pick_folder)
                    .children(sides),
            )
            .when(self.has_folder, |d| d.child(div().flex_none().w(px(24.)).h(px(1.)).my(px(6.)).bg(t.border)))
            .child(
                column()
                    .flex_1()
                    .min_h(px(40.))
                    .w_full()
                    .pt(px(4.))
                    .pb(px(2.))
                    .gap(px(2.))
                    .when(self.has_folder, |d| {
                        d.when(!rows.is_empty(), |d| {
                            d.child(column().id("chats").flex_initial().min_h_0().w_full().gap(px(2.)).overflow_y_scroll().children(rows))
                        })
                        .children(add_chat)
                    }),
            )
            .child(column().flex_none().pt(px(4.)).gap(px(4.)).child(notices_button).child(app_button))
    }
}

fn unread_badge(count: usize, t: Tokens) -> Div {
    let label = if count > 9 { "9+".to_owned() } else { count.to_string() };
    div()
        .debug_selector(|| "notifications-badge".into())
        .absolute()
        .top(px(2.))
        .right(px(2.))
        .min_w(px(15.))
        .h(px(15.))
        .px(px(3.))
        .rounded_full()
        .border_1()
        .border_color(t.bg)
        .bg(t.accent)
        .text_color(t.on_accent)
        .flex()
        .items_center()
        .justify_center()
        .text_size(text(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .line_height(px(12.))
        .child(label)
}

fn notice_tone_icon(tone: Tone, t: Tokens) -> AnyElement {
    let (icon, color) = match tone {
        Tone::Info => (IconName::Info, t.accent),
        Tone::Success => (IconName::CircleCheck, t.ok),
        Tone::Warning => (IconName::TriangleAlert, t.warn),
        Tone::Error => (IconName::CircleX, t.danger),
    };
    Icon::new(icon).size(px(15.)).text_color(color).flex_none().mt(px(2.)).into_any_element()
}

fn notifications_card(frame: &Entity<Frame>, window: &mut Window, cx: &mut Context<PopoverState>) -> impl IntoElement + use<> {
    let t = tokens(cx);
    let max_h = (window.viewport_size().height * 0.6).max(px(180.));
    let entity = notices::global(cx);
    let items: Vec<Notice> = entity.as_ref().map(|n| n.read(cx).iter().cloned().collect()).unwrap_or_default();
    let now = notices::now_ms();
    let clear_entity = entity.clone();

    let header = div()
        .flex()
        .flex_none()
        .items_center()
        .justify_between()
        .px(px(12.))
        .py(px(9.))
        .border_b_1()
        .border_color(t.border)
        .child(div().text_size(text(13.)).font_weight(FontWeight::SEMIBOLD).text_color(t.text).child(t!("Notifications")))
        .when(!items.is_empty(), |d| {
            let clear_entity = clear_entity.clone();
            d.child(
                Button::new("notifications-clear")
                    .debug_selector(|| "notifications-clear".into())
                    .ghost()
                    .xsmall()
                    .label(t!("Clear all"))
                    .on_click(move |_, _, cx| {
                        if let Some(entity) = &clear_entity {
                            entity.update(cx, Notices::clear);
                        }
                    }),
            )
        });

    let body: AnyElement = if items.is_empty() {
        div()
            .debug_selector(|| "notifications-empty".into())
            .px(px(16.))
            .py(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .text_size(text(12.5))
            .text_color(t.muted)
            .child(t!("No notifications yet"))
            .into_any_element()
    } else {
        let rows = items.into_iter().map(|notice| notice_row(frame, entity.clone(), notice, now, t, cx));
        div()
            .id("notifications-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .py(px(4.))
            .children(rows)
            .into_any_element()
    };

    div()
        .debug_selector(|| "notifications-popover".into())
        .flex()
        .flex_col()
        .w(px(380.))
        .max_h(max_h)
        .rounded(px(12.))
        .border_1()
        .border_color(t.border)
        .bg(t.surface)
        .shadow(composer_menu::shadow(cx))
        .text_color(t.text)
        .overflow_hidden()
        .child(header)
        .child(body)
}

enum ResolvedTarget {
    Chat(String),
    Settings(SettingsTab),
    Extension(String),
}

fn resolve_target(frame: &Entity<Frame>, target: &Target, cx: &App) -> Option<ResolvedTarget> {
    match target {
        Target::None => None,
        Target::Chat(key) => {
            let store = frame.read(cx).store.read(cx);
            let resolved = store.current_key(key);
            store.state.session(resolved).map(|_| ResolvedTarget::Chat(resolved.to_owned()))
        }
        Target::Settings(tab_id) => SettingsTab::from_id(tab_id).map(ResolvedTarget::Settings),
        Target::Extension(ext_id) if !ext_id.is_empty() => Some(ResolvedTarget::Extension(ext_id.clone())),
        Target::Extension(_) => None,
    }
}

fn open_resolved_target(frame: &Entity<Frame>, target: ResolvedTarget, window: &mut Window, cx: &mut App) {
    match target {
        ResolvedTarget::Chat(key) => {
            let store = frame.read(cx).store.clone();
            let (resolved, target_window) = {
                let store = store.read(cx);
                let resolved = store.current_key(&key).to_owned();
                let target_window = store.state.session(&resolved).map(|_| store.state.window_of_chat(&resolved));
                (resolved, target_window)
            };
            let Some(target_window) = target_window else { return };
            if target_window != frame.read(cx).window
                && let Some((handle, other_frame)) = windows::frame_and_handle(target_window, cx)
            {
                if let Some(handle) = handle {
                    let _ = handle.update(cx, |_, window, _| window.activate_window());
                }
                other_frame.update(cx, |frame, cx| frame.open(&resolved, cx));
                return;
            }
            frame.update(cx, |frame, cx| frame.open(&resolved, cx));
        }
        ResolvedTarget::Settings(tab) => {
            let frame = frame.clone();
            window.defer(cx, move |window, cx| settings::open(&frame, tab, window, cx));
        }
        ResolvedTarget::Extension(ext_id) => {
            frame.update(cx, |frame, cx| {
                if !frame.open_extension_page(&ext_id, cx) {
                    frame.go_to_side(SideView::Extensions, cx);
                }
            });
        }
    }
}

fn notice_row(
    frame: &Entity<Frame>,
    entity: Option<Entity<Notices>>,
    notice: Notice,
    now: u64,
    t: Tokens,
    cx: &mut Context<PopoverState>,
) -> AnyElement {
    let id = notice.id;
    let unread = !notice.read;
    let resolved = resolve_target(frame, &notice.target, cx);
    let clickable = resolved.is_some();
    let group_name: SharedString = format!("notice-row-{id}").into();
    let row_selector = format!("notice-row-{id}");
    let remove_selector = format!("notice-remove-{id}");
    let time = notices::format_time(notice.at, now);
    let has_title = notice.title.is_some();

    let meta = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .mt(px(3.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .when(unread, |d| {
                    d.child(
                        div()
                            .debug_selector(move || format!("notice-unread-{id}"))
                            .size(px(6.))
                            .rounded_full()
                            .bg(t.accent),
                    )
                })
                .child(div().text_size(text(11.)).text_color(t.muted).child(time))
                .when(notice.count > 1, |d| {
                    d.child(
                        div()
                            .px(px(5.))
                            .py(px(1.))
                            .rounded(px(4.))
                            .bg(t.surface_3)
                            .text_size(text(11.))
                            .text_color(t.text_2)
                            .child(format!("× {}", notice.count)),
                    )
                }),
        )
        .children(notice.action.map(|action| {
            let run = action.run.clone();
            let action_selector = format!("notice-action-{id}");
            Button::new(("notice-action", id))
                .debug_selector(move || action_selector.clone())
                .xsmall()
                .primary()
                .label(action.label)
                .on_click(cx.listener(move |card, _, window, cx| {
                    cx.stop_propagation();
                    run(window, cx);
                    card.dismiss(window, cx);
                }))
        }));

    let content = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap(px(2.))
        .children(notice.title.map(|title| {
            div()
                .text_size(text(12.5))
                .font_weight(FontWeight::SEMIBOLD)
                .line_height(relative(1.35))
                .text_color(t.text)
                .line_clamp(2)
                .child(title)
        }))
        .when(!notice.body.is_empty(), |d| {
            d.child(
                div()
                    .text_size(text(if has_title { 12. } else { 12.5 }))
                    .line_height(relative(1.4))
                    .text_color(if has_title { t.text_2 } else { t.text })
                    .line_clamp(4)
                    .child(notice.body),
            )
        })
        .child(meta);

    let remove = div()
        .id(("notice-remove", id))
        .debug_selector(move || remove_selector.clone())
        .tab_index(0)
        .role(Role::Button)
        .aria_label(t!("Remove notification"))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(20.))
        .rounded(px(4.))
        .cursor_pointer()
        .text_color(t.muted)
        .opacity(0.)
        .group_hover(group_name.clone(), |s| s.opacity(1.))
        .focus_visible(|s| s.opacity(1.).bg(t.hover).text_color(t.text))
        .hover(move |s| s.bg(t.hover).text_color(t.text))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            if let Some(entity) = &entity {
                entity.update(cx, |notices, cx| {
                    notices.remove(id, cx);
                });
            }
        })
        .child(Icon::new(IconName::Close).size(px(12.)));

    let row = div()
        .id(("notice-row", id))
        .debug_selector(move || row_selector.clone())
        .group(group_name)
        .flex()
        .flex_none()
        .items_start()
        .gap(px(9.))
        .mx(px(4.))
        .px(px(8.))
        .py(px(8.))
        .rounded(px(8.))
        .when(unread, |d| d.bg(t.accent_soft))
        .when(clickable, |d| {
            d.cursor_pointer()
                .tab_index(0)
                .hover(move |s| s.bg(t.hover))
                .focus_visible(move |s| s.bg(t.hover))
        })
        .child(notice_tone_icon(notice.tone, t))
        .child(content)
        .child(remove);

    if let Some(target) = resolved {
        let frame = frame.clone();
        row.on_click(cx.listener(move |card, _, window, cx| {
            open_resolved_target(
                &frame,
                match &target {
                    ResolvedTarget::Chat(k) => ResolvedTarget::Chat(k.clone()),
                    ResolvedTarget::Settings(tab) => ResolvedTarget::Settings(*tab),
                    ResolvedTarget::Extension(ext) => ResolvedTarget::Extension(ext.clone()),
                },
                window,
                cx,
            );
            card.dismiss(window, cx);
        }))
        .into_any_element()
    } else {
        row.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell_demo::{sample, session};
    use baton_model::TaskParent;
    use std::prelude::v1::test;

    fn names(rows: &[Row]) -> Vec<String> {
        let name = |row: &Row| match row {
            Row::Chat { key, .. } => key.clone(),
            Row::Task { key, .. } => format!("  {key}"),
            Row::Toggle { open, .. } => format!("  {}", if *open { "-" } else { "+" }),
        };
        rows.iter().map(name).collect()
    }

    #[test]
    fn newest_first_with_tasks_below_their_lead() {
        let state = sample();
        let shown = rows(&state, state.workspace.as_deref(), Some("codex:2"), &Unfolded::new());
        assert_eq!(
            names(&shown)[..7],
            ["claude:1", "  antigravity:t2", "  codex:t1", "  +", "codex:2", "antigravity:3", "claude:4"]
        );
        let badges = shown.iter().filter_map(|row| match row {
            Row::Chat { badge: Some(tone), active, .. } => Some((*tone, *active)),
            _ => None,
        });
        assert_eq!(badges.collect::<Vec<_>>(), [(TaskTone::Run, false), (TaskTone::Run, true), (TaskTone::Wait, false)]);
        let chats: Vec<_> = shown
            .iter()
            .filter_map(|row| match row {
                Row::Chat { key, tip, lead, .. } => Some((key.as_str(), tip.as_str(), *lead)),
                _ => None,
            })
            .take(3)
            .collect();
        assert_eq!(
            chats,
            [
                ("claude:1", "Move to the GPUI UI · lead", true),
                ("codex:2", "Find why search is slow", false),
                ("antigravity:3", "Tighten the release notes draft so it's short and easy to read", false),
            ]
        );
        assert!(matches!(&shown[1], Row::Task { tip, tone: TaskTone::Done, .. } if tip == "Port the color tokens · Waiting to merge"));
        assert!(matches!(&shown[2], Row::Task { tip, tone: TaskTone::Run, .. } if tip == "Build the title bar · Running"));
    }

    #[test]
    fn drafts_and_other_folders_are_left_out_and_lone_tasks_stand_alone() {
        let mut state = AppState::new();
        state.workspace = Some("/a".into());
        let mut lone = session("c:task", "/a", 5);
        lone.parent = Some(TaskParent { key: "c:gone".into(), task_id: "t".into() });
        let draft = Session { draft: true, ..session("c:draft", "/a", 9) };
        state.sessions = vec![session("c:1", "/a", 1), lone, draft, session("c:2", "/b", 8)];
        assert_eq!(names(&rows(&state, state.workspace.as_deref(), None, &Unfolded::new())), ["c:task", "c:1"]);
        state.workspace = None;
        assert!(rows(&state, state.workspace.as_deref(), None, &Unfolded::new()).is_empty());
    }

    #[test]
    fn finished_tasks_fold_and_the_shown_one_stays_visible() {
        let mut state = AppState::new();
        state.workspace = Some("/a".into());
        state.sessions = vec![session("c:lead", "/a", 100)];
        for i in 0..12 {
            let mut task = session(&format!("c:{i}"), "/tmp", i);
            task.parent = Some(TaskParent { key: "c:lead".into(), task_id: "t".into() });
            state.sessions.push(task);
        }
        let count = |shown: Option<&str>, unfolded: &[Fold]| {
            let unfolded = unfolded.iter().map(|fold| ("c:lead".to_owned(), *fold)).collect();
            let rows = rows(&state, state.workspace.as_deref(), shown, &unfolded);
            let tasks = rows.iter().filter(|row| matches!(row, Row::Task { .. })).count();
            (tasks, rows.len() - tasks - 1)
        };
        assert_eq!(count(None, &[]), (0, 1));
        assert_eq!(count(None, &[Fold::Done]), (10, 2));
        assert_eq!(count(None, &[Fold::Done, Fold::Older]), (12, 2));
        assert_eq!(count(Some("c:11"), &[]), (10, 2));
        assert_eq!(count(Some("c:0"), &[]), (12, 2));
    }
}
