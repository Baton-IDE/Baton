//! Tables of an extension's page (`Body::Table`).

use std::{borrow::Cow, cmp::Ordering, ops::Range, rc::Rc};

use baton_ext::page::{Align, Body, Button as ExtButton, Cell, Column, Page, Table, TableRow};
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable as _, Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    input,
    menu::{ContextMenuExt as _, PopupMenu},
    scroll::{ScrollableMask, Scrollbar},
};
use gpui_kit_assets::IconName;
use serde_json::Number;

use crate::{
    ext_part::Part,
    ext_view::{icon_by_name, tone_color},
    side_ui::{empty_page, menu_item},
    theme::{MONO_FONT, Tokens, text, tokens},
};

const HEADER_HEIGHT: Pixels = px(28.);
const ROW_HEIGHT: Pixels = px(28.);
const FOOTER_HEIGHT: Pixels = px(24.);

const MIN_ESTIMATED_WIDTH: f32 = 60.;
const MAX_ESTIMATED_WIDTH: f32 = 320.;
const MIN_DRAG_WIDTH: f32 = 40.;
const MAX_DRAG_WIDTH: f32 = 1_000.;
const WIDTH_SAMPLE_ROWS: usize = 100;
const EMPTY_TABLE_TEXT: &str = mark!("No rows to show.");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SortDir {
    Asc,
    Desc,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sort {
    col: usize,
    dir: SortDir,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Selection {
    /// Index in `order` (as shown).
    row: usize,
    col: usize,
}

#[derive(Clone, Copy, Debug)]
struct ResizeDrag {
    col: usize,
    start_x: Pixels,
    start_width: f32,
}

pub struct ExtTable {
    part: Part,
    page: Rc<Page>,
    focus: FocusHandle,
    v_scroll: UniformListScrollHandle,
    h_scroll: ScrollHandle,
    column_titles: Vec<String>,
    col_widths: Vec<f32>,
    /// Prefix sums of `col_widths` (`len == col_widths.len() + 1`).
    col_origins: Vec<f32>,
    dragged_widths: Vec<Option<f32>>,
    sort: Option<Sort>,
    /// Row indices into `table.rows`, in the order shown.
    order: Vec<usize>,
    selected: Option<Selection>,
    resizing: Option<ResizeDrag>,
    _host_sub: Subscription,
}

impl ExtTable {
    pub fn new(part: Part, page: Rc<Page>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let host_sub = cx.observe(&part.host, |_, _, cx| cx.notify());
        let mut this = Self {
            part,
            page,
            focus: cx.focus_handle(),
            v_scroll: UniformListScrollHandle::new(),
            h_scroll: ScrollHandle::new(),
            column_titles: Vec::new(),
            col_widths: Vec::new(),
            col_origins: vec![0.],
            dragged_widths: Vec::new(),
            sort: None,
            order: Vec::new(),
            selected: None,
            resizing: None,
            _host_sub: host_sub,
        };
        this.sync_table(false);
        this
    }

    /// The page was sent again.
    pub fn set_page(&mut self, page: Rc<Page>, _window: &mut Window, cx: &mut Context<Self>) {
        let prev_selected_id = self.selected.and_then(|sel| {
            let table = self.table()?;
            let &orig = self.order.get(sel.row)?;
            let id = table.rows.get(orig)?.id.clone()?;
            Some((id, sel.col))
        });

        self.page = page;
        self.sync_table(true);

        self.selected = prev_selected_id.and_then(|(id, col)| {
            let table = self.table()?;
            if table.columns.is_empty() {
                return None;
            }
            let shown_row = self.order.iter().position(|&orig| table.rows[orig].id.as_deref() == Some(id.as_str()))?;
            Some(Selection { row: shown_row, col: col.min(table.columns.len() - 1) })
        });

        cx.notify();
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
    }

    fn table(&self) -> Option<&Table> {
        table_of(&self.part, &self.page)
    }

    /// Recomputes column metadata and sorted row indices from `self.page`. Never called from `render`.
    fn sync_table(&mut self, keep_if_same_titles: bool) {
        let page = self.page.clone();
        let Some(table) = table_of(&self.part, &page) else {
            self.column_titles.clear();
            self.col_widths.clear();
            self.col_origins = vec![0.];
            self.dragged_widths.clear();
            self.sort = None;
            self.order.clear();
            self.selected = None;
            return;
        };

        let same_titles = keep_if_same_titles
            && self.column_titles.len() == table.columns.len()
            && self.column_titles.iter().zip(&table.columns).all(|(old, col)| old == &col.title);

        if !same_titles {
            self.column_titles = table.columns.iter().map(|col| col.title.clone()).collect();
            self.dragged_widths = vec![None; table.columns.len()];
            self.sort = None;
            self.h_scroll.set_offset(Point::default());
        } else if self.dragged_widths.len() != table.columns.len() {
            self.dragged_widths.resize(table.columns.len(), None);
        }

        self.col_widths = table
            .columns
            .iter()
            .enumerate()
            .map(|(col_ix, col)| {
                self.dragged_widths
                    .get(col_ix)
                    .copied()
                    .flatten()
                    .unwrap_or_else(|| estimate_column_width(col, col_ix, &table.rows))
            })
            .collect();
        self.rebuild_col_origins();

        if let Some(sort) = self.sort
            && sort.col >= table.columns.len()
        {
            self.sort = None;
        }
        self.order = sort_rows(&table.rows, self.sort);
    }

    fn rebuild_col_origins(&mut self) {
        self.col_origins.clear();
        self.col_origins.reserve(self.col_widths.len() + 1);
        let mut x = 0.0_f32;
        self.col_origins.push(x);
        for &w in &self.col_widths {
            x += w;
            self.col_origins.push(x);
        }
    }

    fn total_width(&self) -> f32 {
        self.col_origins.last().copied().unwrap_or(0.)
    }

    fn toggle_sort(&mut self, col: usize, cx: &mut Context<Self>) {
        let page = self.page.clone();
        let Some(table) = table_of(&self.part, &page) else { return };
        if col >= table.columns.len() {
            return;
        }
        let prev_orig = self.selected.and_then(|sel| self.order.get(sel.row).copied().map(|orig| (orig, sel.col)));
        self.sort = next_sort(self.sort, col);
        self.order = sort_rows(&table.rows, self.sort);
        if let Some((orig, sel_col)) = prev_orig {
            self.selected = self
                .order
                .iter()
                .position(|&row_ix| row_ix == orig)
                .map(|row| Selection { row, col: sel_col });
        }
        cx.notify();
    }

    fn select_cell(&mut self, row: usize, col: usize, scroll: bool, cx: &mut Context<Self>) {
        let Some(table) = self.table() else { return };
        if row >= self.order.len() || col >= table.columns.len() {
            return;
        }
        self.selected = Some(Selection { row, col });
        if scroll {
            self.v_scroll.scroll_to_item(row, ScrollStrategy::Nearest);
            self.scroll_col_into_view(col);
        }
        cx.notify();
    }

    fn scroll_col_into_view(&mut self, col: usize) {
        let viewport_w = f32::from(self.h_scroll.bounds().size.width);
        if viewport_w <= 0. || col + 1 >= self.col_origins.len() {
            return;
        }
        let col_left = self.col_origins[col];
        let col_right = self.col_origins[col + 1];
        let mut offset = self.h_scroll.offset();
        let off_x = f32::from(offset.x);
        if col_left + off_x < 0. {
            offset.x = px(-col_left);
            self.h_scroll.set_offset(offset);
        } else if col_right + off_x > viewport_w {
            offset.x = px((viewport_w - col_right).min(0.));
            self.h_scroll.set_offset(offset);
        }
    }

    fn move_selection(&mut self, d_row: isize, d_col: isize, cx: &mut Context<Self>) {
        let Some(table) = self.table() else { return };
        let rows = self.order.len();
        let cols = table.columns.len();
        if rows == 0 || cols == 0 {
            return;
        }
        let (row, col) = match self.selected {
            Some(sel) => (
                (sel.row as isize + d_row).clamp(0, (rows - 1) as isize) as usize,
                (sel.col as isize + d_col).clamp(0, (cols - 1) as isize) as usize,
            ),
            None => (if d_row < 0 { rows - 1 } else { 0 }, if d_col < 0 { cols - 1 } else { 0 }),
        };
        self.select_cell(row, col, true, cx);
    }

    fn activate_row(&self, shown_row: usize, cx: &mut Context<Self>) {
        let Some(table) = self.table() else { return };
        let Some(&orig_row) = self.order.get(shown_row) else { return };
        let Some(row) = table.rows.get(orig_row) else { return };
        if let Some(target) = &row.open {
            self.part.open(target, cx);
        } else if let Some(invoke) = &row.command {
            self.part.run(&format!("row:{orig_row}"), invoke, cx);
        }
    }

    fn copy_selected_cell(&self, cx: &mut Context<Self>) {
        let Some(sel) = self.selected else { return };
        let Some(table) = self.table() else { return };
        let Some(&orig_row) = self.order.get(sel.row) else { return };
        let text = copy_cell(table, orig_row, sel.col);
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    fn copy_row_text(&self, orig_row: usize) -> Option<String> {
        Some(copy_row(self.table()?, orig_row))
    }

    fn copy_table_text(&self) -> Option<String> {
        Some(copy_table(self.table()?, &self.order))
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let m = event.keystroke.modifiers;
        let key = event.keystroke.key.as_str();
        if m.secondary(cx) && !m.alt && !m.shift && key == "c" {
            self.copy_selected_cell(cx);
            cx.stop_propagation();
            return;
        }
        if m.control || m.platform || m.alt || m.function {
            return;
        }
        match key {
            "up" => self.move_selection(-1, 0, cx),
            "down" => self.move_selection(1, 0, cx),
            "left" => self.move_selection(0, -1, cx),
            "right" => self.move_selection(0, 1, cx),
            "enter" => {
                if let Some(sel) = self.selected {
                    self.activate_row(sel.row, cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn start_resize(&mut self, col: usize, x: Pixels, cx: &mut Context<Self>) {
        let Some(&start_width) = self.col_widths.get(col) else { return };
        self.resizing = Some(ResizeDrag { col, start_x: x, start_width });
        cx.notify();
    }

    fn drag_resize(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = self.resizing else { return };
        let delta = f32::from(event.position.x - drag.start_x);
        let width = (drag.start_width + delta).clamp(MIN_DRAG_WIDTH, MAX_DRAG_WIDTH);
        if let Some(slot) = self.col_widths.get_mut(drag.col)
            && (*slot - width).abs() > 0.25
        {
            *slot = width;
            if let Some(saved) = self.dragged_widths.get_mut(drag.col) {
                *saved = Some(width);
            }
            self.rebuild_col_origins();
            self.clamp_horizontal_scroll();
            cx.notify();
        }
    }

    fn finish_resize(&mut self, cx: &mut Context<Self>) {
        if self.resizing.take().is_some() {
            cx.notify();
        }
    }

    fn clamp_horizontal_scroll(&mut self) {
        let viewport_w = f32::from(self.h_scroll.bounds().size.width);
        if viewport_w <= 0. {
            return;
        }
        let max_scroll = (self.total_width() - viewport_w).max(0.);
        let mut offset = self.h_scroll.offset();
        let clamped = f32::from(offset.x).clamp(-max_scroll, 0.);
        if (f32::from(offset.x) - clamped).abs() > 0.25 {
            offset.x = px(clamped);
            self.h_scroll.set_offset(offset);
        }
    }

    fn render_header(&self, table: &Table, t: Tokens, cx: &mut Context<Self>) -> AnyElement {
        let total_w = self.total_width();
        let cells = table.columns.iter().enumerate().map(|(col_ix, col)| {
            let width = self.col_widths.get(col_ix).copied().unwrap_or(MIN_ESTIMATED_WIDTH);
            let sort_dir = self.sort.filter(|s| s.col == col_ix).map(|s| s.dir);
            let arrow = sort_dir.map(|dir| {
                let icon = match dir {
                    SortDir::Asc => IconName::ArrowUp,
                    SortDir::Desc => IconName::ArrowDown,
                };
                Icon::new(icon).flex_none().size(px(12.)).text_color(t.accent)
            });

            let selector = format!("ext-table-head-{col_ix}");
            let title = col.title.clone();
            let right_align = col.align == Align::Right;

            let title_el = div()
                .min_w_0()
                .truncate()
                .text_size(text(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if sort_dir.is_some() { t.text } else { t.text_2 })
                .when(right_align, |d| d.text_right())
                .child(title.clone());

            let handle_selector = format!("ext-table-resize-{col_ix}");
            let handle = div()
                .id(SharedString::from(handle_selector.clone()))
                .debug_selector(move || handle_selector.clone())
                .occlude()
                .absolute()
                .top_0()
                .bottom_0()
                .right_0()
                .w(px(6.))
                .cursor_col_resize()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.start_resize(col_ix, event.position.x, cx);
                    }),
                )
                .on_click(|_, _, cx| cx.stop_propagation());

            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .role(Role::ColumnHeader)
                .aria_column_index(col_ix)
                .aria_label(title)
                .relative()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4.))
                .w(px(width))
                .h(HEADER_HEIGHT)
                .px(px(8.))
                .border_r_1()
                .border_color(t.border)
                .cursor_pointer()
                .hover(|s| s.bg(t.hover))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.focus.focus(window, cx);
                    this.toggle_sort(col_ix, cx);
                }))
                .map(|d| {
                    if right_align {
                        d.justify_end().children(arrow).child(title_el)
                    } else {
                        d.justify_between().child(title_el).children(arrow)
                    }
                })
                .child(handle)
        });

        div()
            .id("ext-table-head-track")
            .role(Role::Row)
            .aria_row_index(0)
            .flex()
            .flex_none()
            .w_full()
            .h(HEADER_HEIGHT)
            .overflow_x_scroll()
            .track_scroll(&self.h_scroll)
            .bg(t.surface_2)
            .border_b_1()
            .border_color(t.border)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_none()
                    .min_w_full()
                    .w(px(total_w))
                    .h(HEADER_HEIGHT)
                    .children(cells),
            )
            .into_any_element()
    }

    fn render_data_row(
        &self,
        table: &Table,
        shown_row: usize,
        vis_cols: Range<usize>,
        offset_x: f32,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let orig_row = self.order[shown_row];
        let row = &table.rows[orig_row];
        let row_selected = self.selected.is_some_and(|sel| sel.row == shown_row);
        let row_tone_color = tone_color(row.tone, t);
        let left_origin = self.col_origins.get(vis_cols.start).copied().unwrap_or(0.);
        let strip_offset = left_origin + offset_x;

        let cells = vis_cols.map(|col_ix| {
            let width = self.col_widths.get(col_ix).copied().unwrap_or(MIN_ESTIMATED_WIDTH);
            let align = table.columns.get(col_ix).map_or(Align::Left, |col| col.align);
            let cell = row.cells.get(col_ix);
            let is_null = matches!(cell, Some(Cell::Null));
            // One that wasn't sent is empty.
            let display = cell.map(cell_display_text).unwrap_or_default();
            let cell_selected = self.selected == Some(Selection { row: shown_row, col: col_ix });
            let selector = format!("ext-table-cell-{shown_row}-{col_ix}");
            let color = if is_null { t.muted } else { row_tone_color };

            let view_for_menu = cx.entity();
            let part_for_menu = self.part.clone();
            let row_menu = row.menu.clone();

            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .role(Role::GridCell)
                .aria_column_index(col_ix)
                .aria_selected(cell_selected)
                .aria_label(display.clone())
                .relative()
                .flex()
                .flex_none()
                .items_center()
                .w(px(width))
                .h_full()
                .px(px(8.))
                .border_r_1()
                .border_color(t.border)
                .when(cell_selected, |d| d.bg(t.accent_soft))
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    this.focus.focus(window, cx);
                    this.select_cell(shown_row, col_ix, false, cx);
                    if event.click_count() == 2 {
                        this.activate_row(shown_row, cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, _, window, cx| {
                        this.focus.focus(window, cx);
                        this.select_cell(shown_row, col_ix, false, cx);
                    }),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .truncate()
                        .font_family(MONO_FONT)
                        .text_size(text(12.))
                        .text_color(color)
                        .when(align == Align::Right, |d| d.text_right())
                        .child(display),
                )
                .when(cell_selected, |d| {
                    d.child(div().absolute().inset_0().border_1().border_color(t.accent))
                })
                .context_menu(move |menu, _, cx| {
                    build_cell_menu(menu, &view_for_menu, &part_for_menu, orig_row, col_ix, &row_menu, cx)
                })
                .occlude(true)
        });

        div()
            .id(("ext-table-row", shown_row))
            .role(Role::Row)
            .aria_row_index(shown_row + 1)
            .flex()
            .w_full()
            .h(ROW_HEIGHT)
            .overflow_hidden()
            .border_b_1()
            .border_color(t.border)
            .when(row_selected, |d| d.bg(t.hover))
            .when(!row_selected, |d| d.hover(|s| s.bg(t.hover)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_none()
                    .h_full()
                    .ml(px(strip_offset))
                    .children(cells),
            )
            .into_any_element()
    }

    fn render_more_button(&self, button: &ExtButton, cx: &App) -> AnyElement {
        let busy = self.part.runs("more", cx);
        let disabled = button.disabled || busy;
        let part = self.part.clone();
        let invoke = button.invoke.clone();
        let mut el = Button::new("ext-table-more")
            .debug_selector(|| "ext-table-more".into())
            .xsmall()
            .label(button.label.clone())
            .disabled(disabled)
            .on_click(move |_, _, cx| {
                if !disabled {
                    part.run("more", &invoke, cx);
                }
            });
        if let Some(icon) = &button.icon {
            el = el.icon(icon_by_name(Some(icon)));
        }
        if button.danger {
            el = el.danger();
        } else if button.primary {
            el = el.primary();
        }
        el.into_any_element()
    }

    fn render_more_row(&self, button: &ExtButton, cx: &App) -> AnyElement {
        div()
            .flex()
            .items_center()
            .justify_center()
            .w_full()
            .h(ROW_HEIGHT)
            .px(px(8.))
            .child(self.render_more_button(button, cx))
            .into_any_element()
    }

    fn render_footer(&self, row_count: usize, t: Tokens) -> AnyElement {
        div()
            .flex()
            .flex_none()
            .items_center()
            .w_full()
            .h(FOOTER_HEIGHT)
            .px(px(10.))
            .bg(t.surface_2)
            .border_t_1()
            .border_color(t.border)
            .text_size(text(11.))
            .text_color(t.muted)
            .child(format_row_count(row_count))
            .into_any_element()
    }

    fn render_resize_tracker(&self, cx: &mut Context<Self>) -> AnyElement {
        let dragging = self.resizing.is_some();
        let entity = cx.entity();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                if !dragging {
                    return;
                }
                let on_move = entity.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        on_move.update(cx, |this, cx| this.drag_resize(event, cx));
                    }
                });
                let on_up = entity.clone();
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        on_up.update(cx, |this, cx| this.finish_resize(cx));
                    }
                });
            },
        )
        .absolute()
        .size_0()
        .into_any_element()
    }
}

impl Focusable for ExtTable {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ExtTable {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens(cx);
        let Some(table) = self.table() else {
            return div()
                .id("ext-table")
                .debug_selector(|| "ext-table".into())
                .track_focus(&self.focus)
                .size_full()
                .into_any_element();
        };

        let row_count = self.order.len();
        let col_count = table.columns.len();
        let has_more = table.more.is_some();

        let header = self.render_header(table, t, cx);
        let footer = self.render_footer(row_count, t);
        let tracker = self.render_resize_tracker(cx);

        let body: AnyElement = if row_count == 0 {
            let empty_text = table.empty.clone().unwrap_or_else(|| baton_i18n::text(EMPTY_TABLE_TEXT).to_owned());
            let more_btn = table.more.as_ref().map(|btn| self.render_more_button(btn, cx));
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .size_full()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .p(px(16.))
                .text_center()
                .child(empty_page(empty_text, t))
                .children(more_btn)
                .into_any_element()
        } else {
            let item_count = row_count + usize::from(has_more);
            let list = uniform_list(
                "ext-table-list",
                item_count,
                cx.processor(move |this, range: Range<usize>, _, cx| {
                    let t = tokens(cx);
                    let offset_x = f32::from(this.h_scroll.offset().x);
                    let viewport_w = f32::from(this.h_scroll.bounds().size.width);
                    let scroll_x = (-offset_x).max(0.);
                    let vis_cols = visible_col_range(&this.col_origins, scroll_x, viewport_w);
                    let rows_len = this.order.len();

                    // Clone the Rc handle so `this` can be passed to helpers without cloning rows.
                    let page = this.page.clone();
                    let Some(Body::Table(table_ref)) = this.part.body(&page) else { return Vec::new() };

                    range
                        .filter_map(|ix| {
                            if ix < rows_len {
                                Some(this.render_data_row(table_ref, ix, vis_cols.clone(), offset_x, t, cx))
                            } else {
                                table_ref.more.as_ref().map(|btn| this.render_more_row(btn, cx))
                            }
                        })
                        .collect()
                }),
            )
            .track_scroll(&self.v_scroll)
            .size_full();

            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(list)
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .bottom_0()
                        .w(Scrollbar::width())
                        .child(Scrollbar::vertical(&self.v_scroll).viewport_from_layout()),
                )
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(Scrollbar::width())
                        .child(Scrollbar::horizontal(&self.h_scroll).viewport_from_layout()),
                )
                .into_any_element()
        };

        div()
            .id("ext-table")
            .debug_selector(|| "ext-table".into())
            .role(Role::Grid)
            .aria_row_count(row_count + 1)
            .aria_column_count(col_count)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &input::Copy, _, cx| this.copy_selected_cell(cx)))
            .on_key_down(cx.listener(Self::on_key_down))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(t.bg)
            .text_color(t.text)
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(header)
                    .child(body)
                    .child(ScrollableMask::new(Axis::Horizontal, &self.h_scroll)),
            )
            .child(footer)
            .child(tracker)
            .into_any_element()
    }
}

fn build_cell_menu(
    menu: PopupMenu,
    table_view: &Entity<ExtTable>,
    part: &Part,
    orig_row: usize,
    col_ix: usize,
    row_menu: &[ExtButton],
    cx: &App,
) -> PopupMenu {
    let copy_shortcut = if cfg!(target_os = "macos") { "⌘C" } else { "Ctrl+C" };

    let view_cell = table_view.clone();
    let view_row = table_view.clone();
    let view_all = table_view.clone();

    let mut menu = menu
        .min_w(px(170.))
        .item(menu_item(t!("Copy cell"), copy_shortcut, false, false).on_click(move |_, _, cx| {
            let text = view_cell.read(cx).table().map(|table| copy_cell(table, orig_row, col_ix));
            if let Some(text) = text {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }))
        .item(menu_item(t!("Copy row"), "", false, false).on_click(move |_, _, cx| {
            if let Some(text) = view_row.read(cx).copy_row_text(orig_row) {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }))
        .item(menu_item(t!("Copy table"), "", false, false).on_click(move |_, _, cx| {
            if let Some(text) = view_all.read(cx).copy_table_text() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }));

    if !row_menu.is_empty() {
        menu = menu.separator();
        for (idx, btn) in row_menu.iter().enumerate() {
            let place = format!("menu:{orig_row}:{idx}");
            let busy = part.runs(&place, cx);
            let disabled = btn.disabled || busy;
            let part = part.clone();
            let invoke = btn.invoke.clone();
            menu = menu.item(menu_item(btn.label.clone(), "", btn.danger, disabled).on_click(move |_, _, cx| {
                if !disabled {
                    part.run(&place, &invoke, cx);
                }
            }));
        }
    }

    menu
}

fn table_of<'a>(part: &Part, page: &'a Page) -> Option<&'a Table> {
    match part.body(page) {
        Some(Body::Table(table)) => Some(table),
        _ => None,
    }
}

// ---- pure sorting, width estimation, copy formatting, and range helpers ----

fn next_sort(current: Option<Sort>, col: usize) -> Option<Sort> {
    match current {
        Some(Sort { col: c, dir: SortDir::Asc }) if c == col => Some(Sort { col, dir: SortDir::Desc }),
        Some(Sort { col: c, dir: SortDir::Desc }) if c == col => None,
        _ => Some(Sort { col, dir: SortDir::Asc }),
    }
}

fn sort_rows(rows: &[TableRow], sort: Option<Sort>) -> Vec<usize> {
    let mut order: Vec<usize> = (0..rows.len()).collect();
    let Some(Sort { col, dir }) = sort else { return order };
    order.sort_by(|&a, &b| {
        let ca = rows[a].cells.get(col).unwrap_or(&Cell::Null);
        let cb = rows[b].cells.get(col).unwrap_or(&Cell::Null);
        cmp_cells(ca, cb, dir)
    });
    order
}

fn cmp_cells(a: &Cell, b: &Cell, dir: SortDir) -> Ordering {
    match (a, b) {
        (Cell::Null, Cell::Null) => Ordering::Equal,
        (Cell::Null, _) => Ordering::Greater,
        (_, Cell::Null) => Ordering::Less,
        _ => {
            let ord = cmp_non_null_asc(a, b);
            match dir {
                SortDir::Asc => ord,
                SortDir::Desc => ord.reverse(),
            }
        }
    }
}

fn cmp_non_null_asc(a: &Cell, b: &Cell) -> Ordering {
    match (a, b) {
        (Cell::Number(a), Cell::Number(b)) => cmp_numbers(a, b),
        (Cell::Bool(a), Cell::Bool(b)) => a.cmp(b),
        (Cell::Text(a), Cell::Text(b)) => cmp_natural_ci(a, b),
        _ => cell_type_rank(a).cmp(&cell_type_rank(b)),
    }
}

fn cell_type_rank(cell: &Cell) -> u8 {
    match cell {
        Cell::Number(_) => 0,
        Cell::Bool(_) => 1,
        Cell::Text(_) => 2,
        Cell::Null => 3,
    }
}

fn number_as_i128(n: &Number) -> Option<i128> {
    n.as_i64().map(i128::from).or_else(|| n.as_u64().map(i128::from))
}

fn norm_zero(f: f64) -> f64 {
    if f == 0.0 { 0.0 } else { f }
}

fn cmp_numbers(a: &Number, b: &Number) -> Ordering {
    match (number_as_i128(a), number_as_i128(b)) {
        (Some(ia), Some(ib)) => ia.cmp(&ib),
        (Some(ia), None) => cmp_i128_f64(ia, b.as_f64().unwrap_or(0.)),
        (None, Some(ib)) => cmp_i128_f64(ib, a.as_f64().unwrap_or(0.)).reverse(),
        (None, None) => norm_zero(a.as_f64().unwrap_or(0.)).total_cmp(&norm_zero(b.as_f64().unwrap_or(0.))),
    }
}

fn cmp_i128_f64(i: i128, f: f64) -> Ordering {
    // 2^127 is representable exactly in IEEE-754 f64.
    const TWO_127: f64 = 170141183460469231731687303715884105728.0;
    if f.is_nan() {
        return Ordering::Less;
    }
    if f >= TWO_127 {
        return Ordering::Less;
    }
    if f < -TWO_127 {
        return Ordering::Greater;
    }
    let trunc = f.trunc() as i128;
    match i.cmp(&trunc) {
        Ordering::Equal => {
            let frac = f.fract();
            if frac > 0. {
                Ordering::Less
            } else if frac < 0. {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        }
        other => other,
    }
}

/// Natural, case-insensitive string comparison.
///
/// Decomposes each string into ASCII digit runs (compared numerically without overflow) and
/// single non-digit characters (compared by Unicode lowercase). All digit runs sit at `'0'`
/// relative to non-digit characters, preserving transitivity.
fn cmp_natural_ci(a: &str, b: &str) -> Ordering {
    let mut ai = a;
    let mut bi = b;
    let mut leading_zero_tie = Ordering::Equal;

    while !ai.is_empty() && !bi.is_empty() {
        let a_digit = ai.as_bytes()[0].is_ascii_digit();
        let b_digit = bi.as_bytes()[0].is_ascii_digit();

        match (a_digit, b_digit) {
            (true, true) => {
                let (a_num, a_rest) = split_digits(ai);
                let (b_num, b_rest) = split_digits(bi);
                let ord = cmp_digit_runs(a_num, b_num);
                if ord != Ordering::Equal {
                    return ord;
                }
                if leading_zero_tie == Ordering::Equal {
                    leading_zero_tie = a_num.len().cmp(&b_num.len());
                }
                ai = a_rest;
                bi = b_rest;
            }
            (true, false) => {
                let b_char = bi.chars().next().unwrap();
                let b_low = b_char.to_lowercase().next().unwrap_or(b_char);
                return '0'.cmp(&b_low);
            }
            (false, true) => {
                let a_char = ai.chars().next().unwrap();
                let a_low = a_char.to_lowercase().next().unwrap_or(a_char);
                return a_low.cmp(&'0');
            }
            (false, false) => {
                let a_char = ai.chars().next().unwrap();
                let b_char = bi.chars().next().unwrap();
                let ord = a_char.to_lowercase().cmp(b_char.to_lowercase());
                if ord != Ordering::Equal {
                    return ord;
                }
                ai = &ai[a_char.len_utf8()..];
                bi = &bi[b_char.len_utf8()..];
            }
        }
    }

    ai.is_empty().cmp(&bi.is_empty()).reverse().then(leading_zero_tie)
}

fn split_digits(s: &str) -> (&str, &str) {
    let end = s.bytes().position(|b| !b.is_ascii_digit()).unwrap_or(s.len());
    s.split_at(end)
}

fn cmp_digit_runs(a: &str, b: &str) -> Ordering {
    let a_trim = a.trim_start_matches('0');
    let b_trim = b.trim_start_matches('0');
    a_trim.len().cmp(&b_trim.len()).then_with(|| a_trim.cmp(b_trim))
}

fn estimate_column_width(column: &Column, col: usize, rows: &[TableRow]) -> f32 {
    if let Some(width) = column.width
        && width.is_finite()
    {
        return width.clamp(MIN_DRAG_WIDTH, MAX_DRAG_WIDTH);
    }

    // Header: horizontal padding (16) + sort arrow room (18) + title estimate.
    let mut px_width = 34.0 + text_width_px(&column.title, 7.8, 13.0, MAX_ESTIMATED_WIDTH);

    for row in rows.iter().take(WIDTH_SAMPLE_ROWS) {
        let cell_px = match row.cells.get(col).unwrap_or(&Cell::Null) {
            Cell::Null => 16.0 + 4.0 * 7.4,
            Cell::Bool(b) => 16.0 + if *b { 4.0 } else { 5.0 } * 7.4,
            Cell::Number(n) => 16.0 + n.to_string().len() as f32 * 7.4,
            Cell::Text(text) => 16.0 + text_width_px(text, 7.4, 13.0, MAX_ESTIMATED_WIDTH),
        };
        if cell_px > px_width {
            px_width = cell_px;
            if px_width >= MAX_ESTIMATED_WIDTH {
                return MAX_ESTIMATED_WIDTH;
            }
        }
    }

    px_width.ceil().clamp(MIN_ESTIMATED_WIDTH, MAX_ESTIMATED_WIDTH)
}

fn text_width_px(text: &str, narrow: f32, wide: f32, cap: f32) -> f32 {
    let mut width = 0.0_f32;
    for ch in text.chars() {
        width += if ch.is_ascii() { narrow } else { wide };
        if width >= cap {
            return cap;
        }
    }
    width
}

fn visible_col_range(col_origins: &[f32], scroll_x: f32, viewport_width: f32) -> Range<usize> {
    let count = col_origins.len().saturating_sub(1);
    if count == 0 {
        return 0..0;
    }
    if viewport_width <= 0. {
        return 0..count;
    }
    let ends = &col_origins[1..];
    let start = ends.partition_point(|&end| end <= scroll_x);
    let past_end = ends.partition_point(|&end| end <= scroll_x + viewport_width);
    let end = (past_end + 2).min(count).max(start);
    start..end
}

fn cell_display_text(cell: &Cell) -> SharedString {
    match cell {
        Cell::Null => SharedString::new_static("NULL"),
        Cell::Bool(true) => SharedString::new_static("true"),
        Cell::Bool(false) => SharedString::new_static("false"),
        Cell::Number(n) => SharedString::from(n.to_string()),
        Cell::Text(text) => match one_line(text) {
            Cow::Borrowed(s) => SharedString::from(s.to_owned()),
            Cow::Owned(s) => SharedString::from(s),
        },
    }
}

fn one_line(text: &str) -> Cow<'_, str> {
    if !text.contains(['\n', '\r', '\t']) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push(' ');
            }
            '\n' | '\t' => out.push(' '),
            other => out.push(other),
        }
    }
    Cow::Owned(out)
}

fn cell_full_text(cell: &Cell) -> String {
    match cell {
        Cell::Null => String::new(),
        Cell::Bool(true) => "true".to_owned(),
        Cell::Bool(false) => "false".to_owned(),
        Cell::Number(n) => n.to_string(),
        Cell::Text(text) => text.clone(),
    }
}

fn sanitize_tsv(text: &str) -> String {
    one_line(text).into_owned()
}

fn copy_cell(table: &Table, orig_row: usize, col: usize) -> String {
    let cell = table.rows.get(orig_row).and_then(|row| row.cells.get(col)).unwrap_or(&Cell::Null);
    cell_full_text(cell)
}

fn copy_row(table: &Table, orig_row: usize) -> String {
    let Some(row) = table.rows.get(orig_row) else { return String::new() };
    let mut out = String::new();
    for col in 0..table.columns.len() {
        if col > 0 {
            out.push('\t');
        }
        let cell = row.cells.get(col).unwrap_or(&Cell::Null);
        let raw = cell_full_text(cell);
        out.push_str(&sanitize_tsv(&raw));
    }
    out
}

fn copy_table(table: &Table, order: &[usize]) -> String {
    let mut out = String::new();
    for (col, column) in table.columns.iter().enumerate() {
        if col > 0 {
            out.push('\t');
        }
        out.push_str(&sanitize_tsv(&column.title));
    }
    for &orig_row in order {
        out.push('\n');
        out.push_str(&copy_row(table, orig_row));
    }
    out
}

fn format_row_count(count: usize) -> String {
    let digits = count.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3 + 4);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    tn!(count, "{rows} row", "{rows} rows", rows = out)
}

#[cfg(test)]
mod tests {
    use std::prelude::v1::test;

    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use serde_json::{Value, json};

    use super::*;
    use crate::ext_host::tests::{FakeExtApi, shown_part};

    fn parse_table(value: Value) -> Table {
        let page = Page::read(json!({ "body": value })).unwrap();
        let Body::Table(table) = page.body else { panic!("expected table") };
        table
    }

    #[test]
    fn sort_handles_nulls_exact_integers_natural_text_mixed_types_and_stability() {
        // Nulls always stay last in both directions; stability preserves equal ties.
        let table = parse_table(json!({
            "type": "table",
            "columns": [{ "title": "v" }, { "title": "tag" }],
            "rows": [
                { "cells": [null, "null-0"] },
                { "cells": ["item10", "t10"] },
                { "cells": ["Item2", "t2-first"] },
                { "cells": [9007199254740993i64, "big-odd"] },
                { "cells": [9007199254740992i64, "big-even"] },
                { "cells": [10.5, "float"] },
                { "cells": [10, "int"] },
                { "cells": [true, "bool-t"] },
                { "cells": [false, "bool-f"] },
                { "cells": ["item2", "t2-second"] },
                { "cells": [] }
            ]
        }));

        let tags = |order: &[usize]| -> Vec<String> {
            order
                .iter()
                .map(|&i| match table.rows[i].cells.get(1) {
                    Some(Cell::Text(s)) => s.clone(),
                    _ => "missing".to_owned(),
                })
                .collect()
        };

        let asc = sort_rows(&table.rows, Some(Sort { col: 0, dir: SortDir::Asc }));
        assert_eq!(
            tags(&asc),
            [
                "int",
                "float",
                "big-even",
                "big-odd",
                "bool-f",
                "bool-t",
                "t2-first",
                "t2-second",
                "t10",
                "null-0",
                "missing",
            ]
        );

        let desc = sort_rows(&table.rows, Some(Sort { col: 0, dir: SortDir::Desc }));
        assert_eq!(
            tags(&desc),
            [
                "t10",
                "t2-first",
                "t2-second",
                "bool-t",
                "bool-f",
                "big-odd",
                "big-even",
                "float",
                "int",
                "null-0",
                "missing",
            ]
        );

        let none = sort_rows(&table.rows, None);
        assert_eq!(none, (0..table.rows.len()).collect::<Vec<_>>());
    }

    #[test]
    fn sort_compares_u64_and_negative_i64_and_float_precisely() {
        let table = parse_table(json!({
            "type": "table",
            "columns": [{ "title": "n" }],
            "rows": [
                { "cells": [u64::MAX] },
                { "cells": [u64::MAX - 1] },
                { "cells": [i64::MIN] },
                { "cells": [i64::MIN + 1] },
                { "cells": [-1.5] },
                { "cells": [-1] },
                { "cells": [9007199254740992.0] },
                { "cells": [9007199254740993i64] },
            ]
        }));
        let asc = sort_rows(&table.rows, Some(Sort { col: 0, dir: SortDir::Asc }));
        assert_eq!(asc, [2, 3, 4, 5, 6, 7, 1, 0]);
    }

    #[test]
    fn sort_cycle_is_asc_desc_then_none() {
        let s1 = next_sort(None, 2);
        assert_eq!(s1, Some(Sort { col: 2, dir: SortDir::Asc }));
        let s2 = next_sort(s1, 2);
        assert_eq!(s2, Some(Sort { col: 2, dir: SortDir::Desc }));
        let s3 = next_sort(s2, 2);
        assert_eq!(s3, None);
        let s4 = next_sort(s1, 0);
        assert_eq!(s4, Some(Sort { col: 0, dir: SortDir::Asc }));
    }

    #[test]
    fn copy_cell_row_and_table_follow_order_and_sanitize_tsv() {
        let table = parse_table(json!({
            "type": "table",
            "columns": [{ "title": "이름" }, { "title": "메모\t1" }, { "title": "값" }],
            "rows": [
                { "cells": ["첫줄\n둘째줄", "a\tb\r\nc", 42] },
                { "cells": [null, true] }
            ]
        }));

        // Single cell keeps its full multiline text; Null copies as empty.
        assert_eq!(copy_cell(&table, 0, 0), "첫줄\n둘째줄");
        assert_eq!(copy_cell(&table, 0, 1), "a\tb\r\nc");
        assert_eq!(copy_cell(&table, 1, 0), "");
        assert_eq!(copy_cell(&table, 1, 2), "");

        // Row copy replaces tabs and line breaks with spaces and pads missing cells.
        assert_eq!(copy_row(&table, 0), "첫줄 둘째줄\ta b c\t42");
        assert_eq!(copy_row(&table, 1), "\ttrue\t");

        // Table copy includes header and respects shown order.
        assert_eq!(copy_table(&table, &[1, 0]), "이름\t메모 1\t값\n\ttrue\t\n첫줄 둘째줄\ta b c\t42");
    }

    #[test]
    fn width_estimation_clamps_and_samples_first_100_rows_only() {
        let mut rows: Vec<Value> = (0..100).map(|_| json!({ "cells": ["x", "short", "ok"] })).collect();
        // Row 101 is very wide and must not widen column 1.
        rows.push(json!({ "cells": ["x", "w".repeat(200), "ok"] }));
        // Put a very wide value in row 0 of column 2 so it hits the 320 px cap.
        rows[0] = json!({ "cells": ["x", "short", "z".repeat(200)] });

        let table = parse_table(json!({
            "type": "table",
            "columns": [
                { "title": "a", "width": 150.0 },
                { "title": "b" },
                { "title": "c" },
                { "title": "d" }
            ],
            "rows": rows
        }));

        assert_eq!(estimate_column_width(&table.columns[0], 0, &table.rows), 150.0);
        let col1 = estimate_column_width(&table.columns[1], 1, &table.rows);
        assert!((MIN_ESTIMATED_WIDTH..=100.0).contains(&col1), "got {col1}");
        assert_eq!(estimate_column_width(&table.columns[2], 2, &table.rows), MAX_ESTIMATED_WIDTH);
        assert_eq!(estimate_column_width(&table.columns[3], 3, &table.rows), MIN_ESTIMATED_WIDTH);
    }

    #[test]
    fn row_count_and_visible_col_range_helpers() {
        assert_eq!(format_row_count(0), "0 rows");
        assert_eq!(format_row_count(999), "999 rows");
        assert_eq!(format_row_count(1_234), "1,234 rows");
        assert_eq!(format_row_count(20_000), "20,000 rows");

        let origins = [0., 100., 200., 300., 400.];
        assert_eq!(visible_col_range(&origins, 0., 150.), 0..3);
        assert_eq!(visible_col_range(&origins, 120., 150.), 1..4);
        assert_eq!(visible_col_range(&origins, 0., 0.), 0..4);
    }

    fn open_table(page_json: Value, cx: &mut TestAppContext) -> (Entity<ExtTable>, Rc<FakeExtApi>, &mut VisualTestContext) {
        cx.update(gpui_component::init);
        let (part, page, api) = shown_part(page_json, "", cx);
        let (view, cx) = cx.add_window_view(|window, cx| ExtTable::new(part, page, window, cx));
        cx.run_until_parked();
        (view, api, cx)
    }

    fn sample_page() -> Value {
        json!({
            "body": {
                "type": "table",
                "columns": [
                    { "title": "Name", "width": 120 },
                    { "title": "Value", "width": 100, "align": "right" }
                ],
                "rows": [
                    { "id": "r1", "cells": ["item10\nsecond", 20], "command": { "command": "pick", "args": { "id": "r1" } } },
                    { "id": "r2", "cells": ["item2", 5], "command": { "command": "pick", "args": { "id": "r2" } } },
                    { "id": "r3", "cells": [null, 10], "command": { "command": "pick", "args": { "id": "r3" } } }
                ],
                "more": { "label": "더 보기", "command": "load.more", "args": { "offset": 3 } }
            }
        })
    }

    #[gpui::test]
    fn sort_by_click_move_copy_and_enter_runs_command(cx: &mut TestAppContext) {
        let (view, api, cx) = open_table(sample_page(), cx);
        assert!(cx.debug_bounds("ext-table").is_some());

        // Click column 0 header: ascending -> r2 ("item2"), r1 ("item10"), r3 (null last).
        let head0 = cx.debug_bounds("ext-table-head-0").expect("head-0 bounds");
        cx.simulate_click(head0.center(), Modifiers::default());
        assert_eq!(view.read_with(cx, |v, _| v.order.clone()), [1, 0, 2]);

        // Click again: descending -> r1, r2, r3 (null still last).
        cx.simulate_click(head0.center(), Modifiers::default());
        assert_eq!(view.read_with(cx, |v, _| v.order.clone()), [0, 1, 2]);

        // Click again: back to as sent.
        cx.simulate_click(head0.center(), Modifiers::default());
        assert_eq!(view.read_with(cx, |v, _| v.order.clone()), [0, 1, 2]);
        assert_eq!(view.read_with(cx, |v, _| v.sort), None);

        // Sort ascending by column 1 (values: 5, 10, 20 -> orig indices 1, 2, 0).
        let head1 = cx.debug_bounds("ext-table-head-1").expect("head-1 bounds");
        cx.simulate_click(head1.center(), Modifiers::default());
        assert_eq!(view.read_with(cx, |v, _| v.order.clone()), [1, 2, 0]);

        // Click shown cell (0, 0) -> selects row 0 (orig 1: "item2"), move down twice to row 2 (orig 0: "item10\nsecond").
        let cell00 = cx.debug_bounds("ext-table-cell-0-0").expect("cell-0-0 bounds");
        cx.simulate_click(cell00.center(), Modifiers::default());
        assert_eq!(view.read_with(cx, |v, _| v.selected), Some(Selection { row: 0, col: 0 }));

        cx.simulate_keystrokes("down down");
        assert_eq!(view.read_with(cx, |v, _| v.selected), Some(Selection { row: 2, col: 0 }));

        // Copy full text (including newline).
        let copy = if cfg!(target_os = "macos") { "cmd-c" } else { "ctrl-c" };
        cx.simulate_keystrokes(copy);
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some("item10\nsecond"));

        // Move right, copy number cell, then Enter runs the row's command (orig index 0 -> r1).
        cx.simulate_keystrokes("right");
        assert_eq!(view.read_with(cx, |v, _| v.selected), Some(Selection { row: 2, col: 1 }));
        cx.simulate_keystrokes(copy);
        assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("20"));

        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let commands = api.commands();
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].0, "pick");
        assert_eq!(commands[0].1, json!({ "id": "r1" }));

        // Click `more` button: runs `load.more` and stays disabled while in flight.
        let more = cx.debug_bounds("ext-table-more").expect("more button bounds");
        cx.simulate_click(more.center(), Modifiers::default());
        cx.run_until_parked();
        assert_eq!(api.commands().len(), 2);
        assert_eq!(api.commands()[1].0, "load.more");
        assert!(view.read_with(cx, |v, cx| v.part.runs("more", cx)));
    }

    #[gpui::test]
    fn set_page_keeps_sort_dragged_widths_and_selection_by_id(cx: &mut TestAppContext) {
        let (view, _api, cx) = open_table(sample_page(), cx);

        // Sort ascending on column 1 and select row with id "r1" (shown row 2).
        let head1 = cx.debug_bounds("ext-table-head-1").expect("head-1 bounds");
        cx.simulate_click(head1.center(), Modifiers::default());
        let cell20 = cx.debug_bounds("ext-table-cell-2-0").expect("cell-2-0 bounds");
        cx.simulate_click(cell20.center(), Modifiers::default());
        assert_eq!(view.read_with(cx, |v, _| v.selected), Some(Selection { row: 2, col: 0 }));

        // Simulate a user drag width on column 0.
        view.update(cx, |v, cx| {
            v.col_widths[0] = 210.;
            v.dragged_widths[0] = Some(210.);
            v.rebuild_col_origins();
            cx.notify();
        });

        // Send a refreshed page with the same column titles and updated values where "r1" moves to shown row 0.
        let updated = Rc::new(
            Page::read(json!({
                "body": {
                    "type": "table",
                    "columns": [
                        { "title": "Name", "width": 120 },
                        { "title": "Value", "width": 100, "align": "right" }
                    ],
                    "rows": [
                        { "id": "r2", "cells": ["item2", 50] },
                        { "id": "r1", "cells": ["item10", 1] }
                    ]
                }
            }))
            .unwrap(),
        );
        view.update_in(cx, |v, window, cx| v.set_page(updated, window, cx));
        cx.run_until_parked();

        view.read_with(cx, |v, _| {
            assert_eq!(v.sort, Some(Sort { col: 1, dir: SortDir::Asc }));
            assert_eq!(v.order, [1, 0]);
            assert_eq!(v.selected, Some(Selection { row: 0, col: 0 }));
            assert_eq!(v.col_widths[0], 210.);
        });

        // Page where "r1" is gone clears selection, while keeping sort & dragged width.
        let without_r1 = Rc::new(
            Page::read(json!({
                "body": {
                    "type": "table",
                    "columns": [
                        { "title": "Name", "width": 120 },
                        { "title": "Value", "width": 100, "align": "right" }
                    ],
                    "rows": [{ "id": "r2", "cells": ["item2", 50] }]
                }
            }))
            .unwrap(),
        );
        view.update_in(cx, |v, window, cx| v.set_page(without_r1, window, cx));
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert_eq!(v.selected, None);
            assert_eq!(v.sort, Some(Sort { col: 1, dir: SortDir::Asc }));
            assert_eq!(v.col_widths[0], 210.);
        });

        // Page with different column titles resets sort and dragged width.
        let different_cols = Rc::new(
            Page::read(json!({
                "body": {
                    "type": "table",
                    "columns": [
                        { "title": "다른이름", "width": 120 },
                        { "title": "Value", "width": 100 }
                    ],
                    "rows": []
                }
            }))
            .unwrap(),
        );
        view.update_in(cx, |v, window, cx| v.set_page(different_cols, window, cx));
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert_eq!(v.sort, None);
            assert_eq!(v.col_widths[0], 120.);
        });
        // Header stays visible even when rows are empty.
        assert!(cx.debug_bounds("ext-table-head-0").is_some());
        assert!(cx.debug_bounds("ext-table-cell-0-0").is_none());
    }

    #[gpui::test]
    fn drag_resize_updates_width_without_sorting_and_large_table_virtualizes(cx: &mut TestAppContext) {
        let (view, _api, cx) = open_table(sample_page(), cx);

        let handle = cx.debug_bounds("ext-table-resize-0").expect("resize-0 bounds");
        let start = handle.center();
        let moved = point(start.x + px(60.), start.y);
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(moved, Some(MouseButton::Left), Modifiers::default());
        cx.simulate_mouse_up(moved, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        view.read_with(cx, |v, _| {
            assert_eq!(v.sort, None, "dragging resize handle must not trigger sort");
            assert!((v.col_widths[0] - 180.).abs() < 1.0, "width was {}", v.col_widths[0]);
            assert_eq!(v.dragged_widths[0], Some(v.col_widths[0]));
        });

        // Large table: 20,000 rows x 100 columns virtualizes both axes and scrolls with arrow keys.
        let columns: Vec<Value> = (0..100).map(|c| json!({ "title": format!("c{c}"), "width": 100 })).collect();
        let rows: Vec<Value> = (0..20_000).map(|r| json!({ "id": format!("r{r}"), "cells": [r, r * 2] })).collect();
        let big = Rc::new(Page::read(json!({ "body": { "type": "table", "columns": columns, "rows": rows } })).unwrap());
        view.update_in(cx, |v, window, cx| {
            v.set_page(big, window, cx);
            v.focus(window, cx);
        });
        cx.run_until_parked();

        assert!(cx.debug_bounds("ext-table-cell-0-0").is_some());
        assert!(cx.debug_bounds("ext-table-cell-19999-0").is_none(), "offscreen rows must not be rendered");
        assert!(cx.debug_bounds("ext-table-cell-0-99").is_none(), "offscreen columns must not be rendered");

        // Move right past the initial viewport so horizontal scroll brings later columns into view.
        cx.simulate_keystrokes("down");
        for _ in 0..20 {
            cx.simulate_keystrokes("right");
        }
        assert_eq!(view.read_with(cx, |v, _| v.selected), Some(Selection { row: 0, col: 20 }));
        let (offset_x, bounds_w, max_x) = view.read_with(cx, |v, _| {
            (
                f32::from(v.h_scroll.offset().x),
                f32::from(v.h_scroll.bounds().size.width),
                f32::from(v.h_scroll.max_offset().x),
            )
        });
        assert!(offset_x < 0., "expected horizontal scroll; offset_x={offset_x}, bounds_w={bounds_w}, max_x={max_x}");
        assert!(cx.debug_bounds("ext-table-cell-0-20").is_some(), "scrolled-to cell must be visible");
    }
}
