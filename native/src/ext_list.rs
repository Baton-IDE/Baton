//! Lists of an extension's page (`Body::List`): rows and sections that open and close, with the keyboard too.

use std::{collections::HashMap, ops::Range, rc::Rc};

use baton_ext::page::{Body, Button as ExtButton, Page, Row as PageRow, Section as PageSection, Tone};
use gpui::{prelude::*, *};
use gpui_component::{
    Icon,
    menu::{ContextMenuExt as _, PopupMenu},
};

use crate::{
    ext_part::Part,
    ext_view::{icon_by_name, tone_color},
    file_icons::FileIcons,
    shell_menu::tip,
    side_ui::{self, ROW_HEIGHT, chevron_slot, count_pill, empty_page, menu_item, row_actions, row_button, section_title},
    theme::{text, tokens},
};

const KEY_CONTEXT: &str = "ExtList";

actions!(
    baton_ext_view,
    [
        MoveUp,
        MoveDown,
        CollapseOrParent,
        ExpandOrChild,
        ActivateSelected,
    ]
);

pub fn bind_keys(cx: &mut App) {
    let context = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("up", MoveUp, context),
        KeyBinding::new("down", MoveDown, context),
        KeyBinding::new("left", CollapseOrParent, context),
        KeyBinding::new("right", ExpandOrChild, context),
        KeyBinding::new("enter", ActivateSelected, context),
        KeyBinding::new("space", ActivateSelected, context),
    ]);
}

// ---- pure list flattening & collapse state ----

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CollapseState {
    pub sections: HashMap<String, bool>,
    pub rows: HashMap<String, bool>,
}

impl CollapseState {
    pub fn section_open(&mut self, section: &PageSection) -> bool {
        *self.sections.entry(section.id.clone()).or_insert(!section.collapsed)
    }

    pub fn row_open(&mut self, row: &PageRow) -> bool {
        *self.rows.entry(row.id.clone()).or_insert(!row.collapsed)
    }

    pub fn toggle_section(&mut self, id: &str) -> bool {
        let entry = self.sections.entry(id.to_owned()).or_insert(true);
        *entry = !*entry;
        *entry
    }

    pub fn toggle_row(&mut self, id: &str) -> bool {
        let entry = self.rows.entry(id.to_owned()).or_insert(true);
        *entry = !*entry;
        *entry
    }

    pub fn set_section(&mut self, id: &str, open: bool) {
        self.sections.insert(id.to_owned(), open);
    }

    pub fn set_row(&mut self, id: &str, open: bool) {
        self.rows.insert(id.to_owned(), open);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum FlatItem {
    Section {
        id: String,
        title: String,
        count: usize,
        open: bool,
    },
    Row {
        id: String,
        depth: usize,
        parent: Option<SelectedId>,
        has_children: bool,
        open: bool,
        row: Box<PageRow>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SelectedId {
    Section(String),
    Row(String),
}

impl FlatItem {
    pub fn selected_id(&self) -> SelectedId {
        match self {
            Self::Section { id, .. } => SelectedId::Section(id.clone()),
            Self::Row { id, .. } => SelectedId::Row(id.clone()),
        }
    }
}

/// Flattens top-level rows, sections, and nested children into virtual-list rows while preserving
/// open/closed state by `id` across page refreshes.
pub fn flatten_list(rows: &[PageRow], sections: &[PageSection], state: &mut CollapseState) -> Vec<FlatItem> {
    let mut out = Vec::new();
    flatten_rows(rows, 0, None, state, &mut out);
    for section in sections {
        let open = state.section_open(section);
        out.push(FlatItem::Section {
            id: section.id.clone(),
            title: section.title.clone(),
            count: section.rows.len(),
            open,
        });
        if open {
            let parent = Some(SelectedId::Section(section.id.clone()));
            flatten_rows(&section.rows, 0, parent, state, &mut out);
        }
    }
    out
}

fn flatten_rows(
    rows: &[PageRow],
    depth: usize,
    parent: Option<SelectedId>,
    state: &mut CollapseState,
    out: &mut Vec<FlatItem>,
) {
    for row in rows {
        let has_children = !row.children.is_empty();
        let open = if has_children { state.row_open(row) } else { false };
        let id = row.id.clone();
        out.push(FlatItem::Row {
            id: id.clone(),
            depth,
            parent: parent.clone(),
            has_children,
            open,
            row: Box::new(row.clone()),
        });
        if has_children && open {
            flatten_rows(&row.children, depth + 1, Some(SelectedId::Row(id)), state, out);
        }
    }
}

pub struct ExtList {
    part: Part,
    page: Rc<Page>,
    collapse: CollapseState,
    selected: Option<SelectedId>,
    /// `page` as it is shown, for the keyboard and for drawing.
    items: Vec<FlatItem>,
    /// Whether any row has children (controls chevron slot reservation).
    has_tree: bool,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    _icons: Subscription,
}

impl ExtList {
    pub fn new(part: Part, page: Rc<Page>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            part,
            page,
            collapse: CollapseState::default(),
            selected: None,
            items: Vec::new(),
            has_tree: false,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            _icons: cx.observe_global::<FileIcons>(|_, cx| cx.notify()),
        };
        this.rebuild_items();
        this
    }

    /// The page was sent again. What is open and selected stays, by id.
    pub fn set_page(&mut self, page: Rc<Page>, _window: &mut Window, cx: &mut Context<Self>) {
        self.page = page;
        self.rebuild_items();
        cx.notify();
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
    }

    fn rebuild_items(&mut self) {
        self.items.clear();
        self.has_tree = false;
        if let Some(Body::List { rows, sections }) = self.part.body(&self.page) {
            self.items = flatten_list(rows, sections, &mut self.collapse);
            self.has_tree = rows.iter().any(|r| !r.children.is_empty())
                || sections.iter().any(|s| s.rows.iter().any(|r| !r.children.is_empty()));
        }
    }

    fn selected_index(&self) -> Option<usize> {
        let sel = self.selected.as_ref()?;
        self.items.iter().position(|item| item.selected_id() == *sel)
    }

    fn select_at(&mut self, idx: usize, cx: &mut Context<Self>) {
        if let Some(item) = self.items.get(idx) {
            self.selected = Some(item.selected_id());
            self.scroll.scroll_to_item(idx, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn move_vertical(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.items.is_empty() {
            return;
        }
        let next = match self.selected_index() {
            Some(cur) => (cur as isize + delta).clamp(0, (self.items.len() - 1) as isize) as usize,
            None if delta >= 0 => 0,
            None => self.items.len() - 1,
        };
        self.select_at(next, cx);
    }

    fn expand_or_child(&mut self, cx: &mut Context<Self>) {
        let Some(idx) = self.selected_index() else {
            if !self.items.is_empty() {
                self.select_at(0, cx);
            }
            return;
        };
        match &self.items[idx] {
            FlatItem::Section { id, open: false, .. } => {
                let id = id.clone();
                self.collapse.set_section(&id, true);
                self.rebuild_items();
                cx.notify();
            }
            FlatItem::Section { open: true, count, .. } if *count > 0 => {
                if idx + 1 < self.items.len() {
                    self.select_at(idx + 1, cx);
                }
            }
            FlatItem::Row { id, has_children: true, open: false, .. } => {
                let id = id.clone();
                self.collapse.set_row(&id, true);
                self.rebuild_items();
                cx.notify();
            }
            FlatItem::Row { has_children: true, open: true, .. } if idx + 1 < self.items.len() => {
                self.select_at(idx + 1, cx);
            }
            _ => {}
        }
    }

    fn collapse_or_parent(&mut self, cx: &mut Context<Self>) {
        let Some(idx) = self.selected_index() else { return };
        match &self.items[idx] {
            FlatItem::Section { id, open: true, .. } => {
                let id = id.clone();
                self.collapse.set_section(&id, false);
                self.rebuild_items();
                cx.notify();
            }
            FlatItem::Row { id, has_children: true, open: true, .. } => {
                let id = id.clone();
                self.collapse.set_row(&id, false);
                self.rebuild_items();
                cx.notify();
            }
            FlatItem::Row { parent: Some(parent), .. } => {
                let parent = parent.clone();
                if let Some(parent_idx) = self.items.iter().position(|it| it.selected_id() == parent) {
                    self.select_at(parent_idx, cx);
                }
            }
            _ => {}
        }
    }

    fn activate_selected(&mut self, cx: &mut Context<Self>) {
        let Some(idx) = self.selected_index() else { return };
        let item = self.items[idx].clone();
        self.activate_item(&item, cx);
    }

    fn activate_item(&mut self, item: &FlatItem, cx: &mut Context<Self>) {
        match item {
            FlatItem::Section { id, .. } => {
                self.collapse.toggle_section(id);
                self.rebuild_items();
                cx.notify();
            }
            FlatItem::Row { id, has_children, row, .. } => {
                if let Some(target) = &row.open {
                    self.part.open(target, cx);
                } else if let Some(invoke) = &row.command {
                    self.part.run(&format!("row:{id}"), invoke, cx);
                } else if *has_children {
                    self.collapse.toggle_row(id);
                    self.rebuild_items();
                    cx.notify();
                }
            }
        }
    }

    fn render_item(&self, idx: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let item = self.items.get(idx)?;
        let t = tokens(cx);
        let selected = self.selected.as_ref() == Some(&item.selected_id());
        match item {
            FlatItem::Section { id, title, count, open } => {
                let id_click = id.clone();
                let open = *open;
                let selector = format!("ext-section-{id}");
                let el = div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .role(Role::Button)
                    .aria_expanded(open)
                    .aria_selected(selected)
                    .aria_label(tn!(*count, "{title}, {n} item", "{title}, {n} items", title))
                    .tab_index(0)
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .w_full()
                    .h(ROW_HEIGHT)
                    .pr(px(8.))
                    .cursor_pointer()
                    .border_1()
                    .border_color(transparent_black())
                    .focus_visible(|s| s.border_color(t.accent))
                    .when(selected, |s| s.bg(t.accent_soft))
                    .when(!selected, |s| s.hover(|h| h.bg(t.hover)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.focus.focus(window, cx);
                        this.selected = Some(SelectedId::Section(id_click.clone()));
                        this.collapse.toggle_section(&id_click);
                        this.rebuild_items();
                        cx.notify();
                    }))
                    .child(section_title(title.clone(), open, t))
                    .child(count_pill(count.to_string(), t));
                Some(el.into_any_element())
            }
            FlatItem::Row { id, depth, has_children, open, row, .. } => {
                let row_id = id.clone();
                let group_name: SharedString = format!("ext-row-{}", id).into();
                let selector = format!("ext-row-{id}");
                let has_children = *has_children;
                let open = *open;
                let indent = px(8. + *depth as f32 * 14.);

                let chevron = (self.has_tree || has_children).then(|| {
                    let toggle_id = row_id.clone();
                    let slot = chevron_slot(has_children.then_some(open), t);
                    if has_children {
                        div()
                            .id(SharedString::from(format!("ext-chevron-{id}")))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.collapse.toggle_row(&toggle_id);
                                this.rebuild_items();
                                cx.notify();
                            }))
                            .child(slot)
                            .into_any_element()
                    } else {
                        slot.into_any_element()
                    }
                });

                let icon_el: Option<AnyElement> = if let Some(path) = &row.file {
                    Some(side_ui::file_icon(path, t, cx))
                } else {
                    row.icon.as_deref().map(|name| {
                        let color = if row.tone == Tone::Normal { t.muted } else { tone_color(row.tone, t) };
                        Icon::new(icon_by_name(Some(name))).flex_none().size(px(14.)).text_color(color).into_any_element()
                    })
                };

                let title_color = tone_color(row.tone, t);
                let title_el = div()
                    .flex_none()
                    .max_w(relative(0.85))
                    .truncate()
                    .text_size(text(12.5))
                    .text_color(title_color)
                    .child(row.title.clone());

                let subtitle_el = row.subtitle.as_ref().map(|sub| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(text(11.5))
                        .text_color(t.muted)
                        .child(sub.clone())
                });

                let spacer = subtitle_el.is_none().then(|| div().flex_1().min_w_0());

                let detail_el = row.detail.as_ref().map(|det| {
                    div()
                        .flex_none()
                        .text_size(text(11.))
                        .text_color(t.muted)
                        .child(det.clone())
                });

                let action_buttons: Vec<AnyElement> = row
                    .actions
                    .iter()
                    .enumerate()
                    .map(|(act_idx, btn)| {
                        let place = format!("row:{id}:action:{act_idx}");
                        let enabled = !btn.disabled && !self.part.runs(&place, cx);
                        let icon = icon_by_name(btn.icon.as_deref());
                        let (part, invoke) = (self.part.clone(), btn.invoke.clone());
                        let mut el = row_button(
                            SharedString::from(format!("ext-act-{id}-{act_idx}")),
                            icon,
                            btn.label.clone(),
                            enabled,
                            t,
                        );
                        if enabled {
                            el = el.on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                part.run(&place, &invoke, cx);
                            });
                        }
                        el.into_any_element()
                    })
                    .collect();

                let actions_el = (!action_buttons.is_empty()).then(|| {
                    row_actions(format!("ext-acts-{id}"), group_name.clone(), 5., action_buttons)
                });

                let item_for_click = item.clone();
                let id_for_select = row_id.clone();
                let el = div()
                    .id(group_name.clone())
                    .group(group_name)
                    .debug_selector(move || selector.clone())
                    .role(if self.has_tree { Role::TreeItem } else { Role::ListItem })
                    .aria_selected(selected)
                    .aria_label(row.title.clone())
                    .when(has_children, |d| d.aria_expanded(open))
                    .tab_index(0)
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .w_full()
                    .h(ROW_HEIGHT)
                    .pl(indent)
                    .pr(px(8.))
                    .cursor_pointer()
                    .border_1()
                    .border_color(transparent_black())
                    .focus_visible(|s| s.border_color(t.accent))
                    .when(selected, |s| s.bg(t.accent_soft))
                    .when(!selected, |s| s.hover(|h| h.bg(t.hover)))
                    .when_some(row.tooltip.clone(), |d, text| d.tooltip(tip(text)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.focus.focus(window, cx);
                        this.selected = Some(SelectedId::Row(id_for_select.clone()));
                        this.activate_item(&item_for_click, cx);
                        cx.notify();
                    }))
                    .children(chevron)
                    .children(icon_el)
                    .child(title_el)
                    .children(subtitle_el)
                    .children(spacer)
                    .children(detail_el)
                    .children(actions_el);

                if !row.menu.is_empty() {
                    let (menu_items, part) = (row.menu.clone(), self.part.clone());
                    return Some(
                        el.context_menu(move |menu, _, cx| build_row_menu(menu, &menu_items, &part, &row_id, cx))
                        .occlude(true)
                        .into_any_element(),
                    );
                }

                Some(el.into_any_element())
            }
        }
    }
}

fn build_row_menu(menu: PopupMenu, items: &[ExtButton], part: &Part, row: &str, cx: &App) -> PopupMenu {
    items.iter().enumerate().fold(menu.min_w(px(170.)), |menu, (idx, btn)| {
        let place = format!("row:{row}:menu:{idx}");
        let disabled = btn.disabled || part.runs(&place, cx);
        let (part, invoke) = (part.clone(), btn.invoke.clone());
        menu.item(menu_item(btn.label.clone(), "", btn.danger, disabled).on_click(move |_, _, cx| {
            if !disabled {
                part.run(&place, &invoke, cx);
            }
        }))
    })
}

impl Render for ExtList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = if self.items.is_empty() {
            empty_page(t!("No items to show."), tokens(cx)).flex_1().size_full().p(px(16.)).into_any_element()
        } else {
            let list = uniform_list(
                "ext-view-list",
                self.items.len(),
                cx.processor(|this, range: Range<usize>, _, cx| {
                    range.filter_map(|at| this.render_item(at, cx)).collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.scroll)
            .size_full();
            div()
                .id("ext-view-list-wrap")
                .role(if self.has_tree { Role::Tree } else { Role::List })
                .flex_1()
                .min_h_0()
                .py(px(4.))
                .child(list)
                .into_any_element()
        };
        div()
            .track_focus(&self.focus)
            .key_context(KEY_CONTEXT)
            .on_action(cx.listener(|this, _: &MoveUp, _, cx| this.move_vertical(-1, cx)))
            .on_action(cx.listener(|this, _: &MoveDown, _, cx| this.move_vertical(1, cx)))
            .on_action(cx.listener(|this, _: &CollapseOrParent, _, cx| this.collapse_or_parent(cx)))
            .on_action(cx.listener(|this, _: &ExpandOrChild, _, cx| this.expand_or_child(cx)))
            .on_action(cx.listener(|this, _: &ActivateSelected, _, cx| this.activate_selected(cx)))
            .flex()
            .flex_col()
            .size_full()
            .child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ext_host::tests::shown_part,
        ext_view::tests::{click, open, send_again},
    };
    use serde_json::{Value, json};
    use std::prelude::v1::test;

    #[test]
    fn flatten_list_preserves_collapse_state_by_id_across_refreshes() {
        let make_page = || {
            Page::read(json!({
                "body": {
                    "type": "list",
                    "rows": [
                        {
                            "id": "r1",
                            "title": "Top",
                            "collapsed": false,
                            "children": [
                                { "id": "r1a", "title": "Child A" },
                                { "id": "r1b", "title": "Child B" }
                            ]
                        }
                    ],
                    "sections": [
                        {
                            "id": "s1",
                            "title": "Open Section",
                            "collapsed": false,
                            "rows": [{ "id": "sr1", "title": "In S1" }]
                        },
                        {
                            "id": "s2",
                            "title": "Closed Section",
                            "collapsed": true,
                            "rows": [{ "id": "sr2", "title": "In S2" }]
                        }
                    ]
                }
            }))
            .unwrap()
        };

        let page1 = make_page();
        let Body::List { rows, sections } = &page1.body else { panic!() };
        let mut state = CollapseState::default();
        let flat = flatten_list(rows, sections, &mut state);
        let ids: Vec<SelectedId> = flat.iter().map(FlatItem::selected_id).collect();
        assert_eq!(
            ids,
            [
                SelectedId::Row("r1".into()),
                SelectedId::Row("r1a".into()),
                SelectedId::Row("r1b".into()),
                SelectedId::Section("s1".into()),
                SelectedId::Row("sr1".into()),
                SelectedId::Section("s2".into()),
            ]
        );

        // User collapses r1 and opens s2.
        state.toggle_row("r1");
        state.toggle_section("s2");

        // On refresh with a freshly parsed page (where r1.collapsed=false, s2.collapsed=true),
        // the user's open/closed choices stay preserved by id.
        let page2 = make_page();
        let Body::List { rows, sections } = &page2.body else { panic!() };
        let flat2 = flatten_list(rows, sections, &mut state);
        let ids2: Vec<SelectedId> = flat2.iter().map(FlatItem::selected_id).collect();
        assert_eq!(
            ids2,
            [
                SelectedId::Row("r1".into()),
                SelectedId::Section("s1".into()),
                SelectedId::Row("sr1".into()),
                SelectedId::Section("s2".into()),
                SelectedId::Row("sr2".into()),
            ]
        );
    }

    #[gpui::test]
    fn keys_move_open_and_run_and_a_refresh_keeps_the_selection(cx: &mut TestAppContext) {
        let page = json!({ "body": { "type": "list",
            "rows": [
                { "id": "a", "title": "A", "command": { "command": "a", "args": 1 },
                  "actions": [{ "label": "Clear", "icon": "trash", "command": "remove" }] },
                { "id": "b", "title": "B", "children": [{ "id": "b1", "title": "B1", "command": { "command": "b1" } }] },
            ],
            "sections": [{ "id": "s", "title": "S", "rows": [{ "id": "c", "title": "C" }] }],
        } });
        let (part, shown, api) = shown_part(page.clone(), "", cx);
        let list_part = part.clone();
        let (list, cx) = open(cx, move |window, cx| ExtList::new(list_part, shown, window, cx));
        let selected = |cx: &mut VisualTestContext| list.read_with(cx, |list, _| list.selected.clone());
        list.update_in(cx, |list, window, cx| list.focus(window, cx));
        cx.simulate_keystrokes("down enter down left");
        assert_eq!(api.commands(), [("a".into(), json!(1), json!({}))]);
        assert_eq!(selected(cx), Some(SelectedId::Row("b".into())));
        cx.run_until_parked();
        assert!(cx.debug_bounds("ext-row-b1").is_none());

        // What sends the page again gives the list the new one.
        send_again(&part, &api, page, cx);
        let sent = part.host.read_with(cx, |host, _| host.page("todo-ext", "todos", "").page.unwrap());
        list.update_in(cx, |list, window, cx| list.set_page(sent, window, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("ext-row-b1").is_none(), "it stays closed");
        cx.simulate_keystrokes("right right enter left left");
        assert_eq!(api.commands()[1], ("b1".into(), Value::Null, json!({})));
        assert_eq!(selected(cx), Some(SelectedId::Row("b".into())));

        click("ext-section-s", cx);
        assert!(cx.debug_bounds("ext-row-c").is_none());
        assert_eq!(selected(cx), Some(SelectedId::Section("s".into())));
        list.update(cx, |list, cx| {
            let invoke = baton_ext::page::Invoke { command: "remove".into(), args: Value::Null };
            list.part.run("row:a:action:0", &invoke, cx);
            assert!(list.part.runs("row:a:action:0", cx) && !list.part.runs("row:a:menu:0", cx));
        });
    }
}
