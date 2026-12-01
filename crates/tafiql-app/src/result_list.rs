//! The result list shown under the editor until the virtualized Result
//! Grid lands (T5).
//!
//! An IDE-style list per the design guides for dense data: a summary bar
//! (row count, time, truncation), a two-tier header (name, then type), a
//! row-number gutter, a faint full grid, comparable numbers right-aligned,
//! and one fixed lane per column shared by the header and every row. Both
//! axes get an always-visible, draggable scrollbar (gpui draws none). A cell
//! can be selected with the mouse or the arrow keys and copied with Ctrl+C.

use std::sync::Arc;

use gpui::{
    actions, div, point, prelude::*, px, uniform_list, App, ClipboardItem, Context, FocusHandle,
    Focusable, FontWeight, KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels,
    ScrollHandle, ScrollStrategy, SharedString, UniformListScrollHandle, Window,
};
use tafiql_core::QueryResult;

use crate::i18n::I18n;
use crate::message::Message;
use crate::theme::Theme;

actions!(
    result_list,
    [SelectUp, SelectDown, SelectLeft, SelectRight, CopyCell]
);

const CONTEXT: &str = "ResultList";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", SelectUp, Some(CONTEXT)),
        KeyBinding::new("down", SelectDown, Some(CONTEXT)),
        KeyBinding::new("left", SelectLeft, Some(CONTEXT)),
        KeyBinding::new("right", SelectRight, Some(CONTEXT)),
        KeyBinding::new("secondary-c", CopyCell, Some(CONTEXT)),
    ]);
}

/// Compact table row (design guides, "Density tiers": tables ~26px).
const ROW_HEIGHT: f32 = 26.;
/// Two tiers: column name over column type.
const HEADER_HEIGHT: f32 = 42.;
const TEXT_SIZE: f32 = 12.;
const TYPE_TEXT_SIZE: f32 = 11.;
/// Advance of one monospace character at [`TEXT_SIZE`].
const CHAR_WIDTH: f32 = 7.2;
/// Leading plus trailing cell inset.
const CELL_INSET: f32 = 24.;
/// Room for the ✓/✗ mark in front of a boolean.
const BOOL_MARK: usize = 2;
const MIN_COLUMN_WIDTH: f32 = 64.;
const MAX_COLUMN_WIDTH: f32 = 360.;
/// Rows sampled to size columns: representative, and cheap enough to run
/// once per result.
const SAMPLE_ROWS: usize = 200;
const NULL_LABEL: &str = "NULL";
/// Scrollbar track thickness and the thumb's inset within it.
const SCROLLBAR: f32 = 10.;
const THUMB_INSET: f32 = 2.;
const MIN_THUMB: f32 = 24.;

struct ColumnLayout {
    width: f32,
    /// Every sampled value is a number, so the column is right-aligned.
    numeric: bool,
    boolean: bool,
}

/// Column lanes for one result, measured once when the result arrives.
struct ResultLayout {
    gutter: f32,
    columns: Vec<ColumnLayout>,
    total: f32,
}

impl ResultLayout {
    fn measure(result: &QueryResult) -> Self {
        let sample = &result.rows[..result.rows.len().min(SAMPLE_ROWS)];
        let columns: Vec<ColumnLayout> = result
            .columns
            .iter()
            .enumerate()
            .map(|(col, name)| {
                let type_name = result.column_types.get(col).map_or("", String::as_str);
                let boolean = type_name == "bool";
                let widest_value = sample
                    .iter()
                    .map(|row| match row[col].as_deref() {
                        None => NULL_LABEL.len(),
                        Some(_) if boolean => "false".len() + BOOL_MARK,
                        Some(text) => text.chars().count(),
                    })
                    .max()
                    .unwrap_or(0);
                let widest = widest_value
                    .max(name.chars().count())
                    .max(type_name.chars().count());
                let mut values = sample.iter().filter_map(|row| row[col].as_deref());
                let numeric = !boolean
                    && values.clone().next().is_some()
                    && values.all(|value| value.parse::<f64>().is_ok());
                ColumnLayout {
                    width: chars_to_width(widest).clamp(MIN_COLUMN_WIDTH, MAX_COLUMN_WIDTH),
                    numeric,
                    boolean,
                }
            })
            .collect();
        let gutter = chars_to_width(result.rows.len().max(1).to_string().len());
        let total = gutter + columns.iter().map(|c| c.width).sum::<f32>();
        Self {
            gutter,
            columns,
            total,
        }
    }
}

fn chars_to_width(chars: usize) -> f32 {
    chars as f32 * CHAR_WIDTH + CELL_INSET
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Axis {
    Horizontal,
    Vertical,
}

/// What one scrollbar shows, from the last layout of its scroll region.
#[derive(Clone, Copy)]
struct Thumb {
    /// Offset of the thumb along the track.
    start: f32,
    len: f32,
    /// Content pixels scrolled per track pixel dragged.
    scale: f32,
    /// How far the content is scrolled.
    scrolled: f32,
}

impl Thumb {
    /// `None` when everything fits and there is nothing to scroll.
    fn compute(viewport: f32, max_scroll: f32, scrolled: f32) -> Option<Self> {
        if viewport <= 0. || max_scroll < 1. {
            return None;
        }
        let track = viewport;
        let len = (viewport / (viewport + max_scroll) * track).clamp(MIN_THUMB.min(track), track);
        let travel = (track - len).max(1.);
        Some(Self {
            start: (scrolled / max_scroll).clamp(0., 1.) * travel,
            len,
            scale: max_scroll / travel,
            scrolled,
        })
    }
}

/// An in-progress scrollbar drag.
struct Drag {
    axis: Axis,
    pointer_start: f32,
    scrolled_start: f32,
    scale: f32,
}

pub struct ResultList {
    result: Arc<QueryResult>,
    layout: Arc<ResultLayout>,
    elapsed_ms: u128,
    /// The selected cell as (row, column).
    selected: Option<(usize, usize)>,
    /// The last copy succeeded and nothing changed since: the copy button
    /// says so instead of offering to copy again.
    copied: bool,
    rows_scroll: UniformListScrollHandle,
    columns_scroll: ScrollHandle,
    drag: Option<Drag>,
    focus_handle: FocusHandle,
}

impl ResultList {
    pub fn new(result: Arc<QueryResult>, elapsed_ms: u128, cx: &mut Context<Self>) -> Self {
        Self {
            layout: Arc::new(ResultLayout::measure(&result)),
            result,
            elapsed_ms,
            selected: None,
            copied: false,
            rows_scroll: UniformListScrollHandle::new(),
            columns_scroll: ScrollHandle::new(),
            drag: None,
            focus_handle: cx.focus_handle().tab_stop(true),
        }
    }

    fn select(&mut self, row: usize, col: usize, cx: &mut Context<Self>) {
        self.selected = Some((row, col));
        self.copied = false;
        cx.notify();
    }

    /// Move the selection; the first arrow press selects the first cell.
    fn move_selection(&mut self, rows: isize, cols: isize, cx: &mut Context<Self>) {
        if self.result.rows.is_empty() {
            return;
        }
        let (last_row, last_col) = (
            self.result.rows.len() - 1,
            self.result.columns.len().saturating_sub(1),
        );
        let (row, col) = match self.selected {
            None => (0, 0),
            Some((row, col)) => (
                row.saturating_add_signed(rows).min(last_row),
                col.saturating_add_signed(cols).min(last_col),
            ),
        };
        let strategy = if rows > 0 {
            ScrollStrategy::Bottom
        } else {
            ScrollStrategy::Top
        };
        self.rows_scroll.scroll_to_item(row, strategy);
        self.select(row, col, cx);
    }

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(-1, 0, cx);
    }

    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(1, 0, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(0, -1, cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(0, 1, cx);
    }

    /// Copy the selected cell's value; NULL copies as an empty string.
    fn copy_cell(&mut self, _: &CopyCell, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((row, col)) = self.selected {
            let value = self.result.rows[row][col].clone().unwrap_or_default();
            cx.write_to_clipboard(ClipboardItem::new_string(value));
        }
    }

    /// Copy every row shown, with headers, as tab-separated text that
    /// pastes into a spreadsheet.
    fn copy_all(&mut self, cx: &mut Context<Self>) {
        let mut text = self.result.columns.join("\t");
        for row in &self.result.rows {
            text.push('\n');
            let cells: Vec<&str> = row.iter().map(|v| v.as_deref().unwrap_or("")).collect();
            text.push_str(&cells.join("\t"));
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = true;
        cx.notify();
    }

    // ---- scrolling ---------------------------------------------------------

    fn rows_handle(&self) -> ScrollHandle {
        self.rows_scroll.0.borrow().base_handle.clone()
    }

    fn thumb(&self, axis: Axis) -> Option<Thumb> {
        match axis {
            Axis::Horizontal => {
                let handle = &self.columns_scroll;
                Thumb::compute(
                    f32::from(handle.bounds().size.width),
                    f32::from(handle.max_offset().width),
                    -f32::from(handle.offset().x),
                )
            }
            Axis::Vertical => {
                let handle = self.rows_handle();
                Thumb::compute(
                    f32::from(handle.bounds().size.height),
                    f32::from(handle.max_offset().height),
                    -f32::from(handle.offset().y),
                )
            }
        }
    }

    /// Scroll `axis` so that `scrolled` content pixels are hidden before the
    /// viewport.
    fn scroll_to(&self, axis: Axis, scrolled: f32) {
        match axis {
            Axis::Horizontal => {
                let handle = &self.columns_scroll;
                let max = f32::from(handle.max_offset().width);
                let y = handle.offset().y;
                handle.set_offset(point(px(-scrolled.clamp(0., max)), y));
            }
            Axis::Vertical => {
                let handle = self.rows_handle();
                let max = f32::from(handle.max_offset().height);
                let x = handle.offset().x;
                handle.set_offset(point(x, px(-scrolled.clamp(0., max))));
            }
        }
    }

    fn start_drag(&mut self, axis: Axis, pointer: f32, cx: &mut Context<Self>) {
        if let Some(thumb) = self.thumb(axis) {
            self.drag = Some(Drag {
                axis,
                pointer_start: pointer,
                scrolled_start: thumb.scrolled,
                scale: thumb.scale,
            });
            cx.notify();
        }
    }

    /// A click on the track (not the thumb) centers the thumb there.
    fn jump_to(&mut self, axis: Axis, along_track: f32, cx: &mut Context<Self>) {
        if let Some(thumb) = self.thumb(axis) {
            self.scroll_to(axis, (along_track - thumb.len / 2.) * thumb.scale);
            cx.notify();
        }
    }

    fn on_drag_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = &self.drag else {
            return;
        };
        let pointer = match drag.axis {
            Axis::Horizontal => f32::from(event.position.x),
            Axis::Vertical => f32::from(event.position.y),
        };
        let scrolled = drag.scrolled_start + (pointer - drag.pointer_start) * drag.scale;
        self.scroll_to(drag.axis, scrolled);
        cx.notify();
    }

    fn end_drag(&mut self, cx: &mut Context<Self>) {
        if self.drag.take().is_some() {
            cx.notify();
        }
    }

    fn render_scrollbar(
        &self,
        axis: Axis,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let horizontal = axis == Axis::Horizontal;
        let track = div()
            .id(if horizontal {
                "h-scrollbar"
            } else {
                "v-scrollbar"
            })
            .relative()
            .flex_none()
            .bg(theme.table_header)
            .map(|this| {
                if horizontal {
                    this.h(px(SCROLLBAR)).flex_1().border_t_1()
                } else {
                    this.w(px(SCROLLBAR)).h_full().border_l_1()
                }
            })
            .border_color(theme.grid_line);
        let Some(thumb) = self.thumb(axis) else {
            return track;
        };
        let dragging = self.drag.as_ref().is_some_and(|d| d.axis == axis);
        let thumb_el = div()
            .id(if horizontal { "h-thumb" } else { "v-thumb" })
            .absolute()
            .rounded_full()
            .bg(if dragging {
                theme.muted_foreground
            } else {
                theme.border
            })
            .hover(|this| this.bg(theme.muted_foreground))
            .map(|this| {
                let thickness = px(SCROLLBAR - 2. * THUMB_INSET - 1.);
                if horizontal {
                    this.left(px(thumb.start))
                        .w(px(thumb.len))
                        .top(px(THUMB_INSET))
                        .h(thickness)
                } else {
                    this.top(px(thumb.start))
                        .h(px(thumb.len))
                        .left(px(THUMB_INSET))
                        .w(thickness)
                }
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let pointer = if horizontal {
                        event.position.x
                    } else {
                        event.position.y
                    };
                    this.start_drag(axis, f32::from(pointer), cx);
                }),
            );
        track
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    let origin = this.track_origin(axis);
                    let pointer = if horizontal {
                        event.position.x
                    } else {
                        event.position.y
                    };
                    this.jump_to(axis, f32::from(pointer - origin), cx);
                }),
            )
            .child(thumb_el)
    }

    /// Where a track starts in window coordinates: tracks span exactly the
    /// viewport of the region they scroll.
    fn track_origin(&self, axis: Axis) -> Pixels {
        match axis {
            Axis::Horizontal => self.columns_scroll.bounds().origin.x,
            Axis::Vertical => self.rows_handle().bounds().origin.y,
        }
    }

    // ---- rendering ---------------------------------------------------------

    fn render_bar(&self, i18n: &I18n, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.result.rows.len();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .px_3()
            .h(px(32.))
            .bg(theme.table_header)
            .border_b_1()
            .border_color(theme.border)
            .text_size(px(12.))
            .text_color(theme.muted_foreground)
            .child(
                div().text_color(theme.foreground).child(
                    Message::new("result-row-count")
                        .arg("count", count)
                        .render(i18n),
                ),
            )
            .child(
                Message::new("result-elapsed")
                    .arg("ms", self.elapsed_ms)
                    .render(i18n),
            )
            .when(self.result.truncated, |this| {
                this.child(
                    div()
                        .px_2()
                        .rounded_sm()
                        .bg(theme.warning_background)
                        .text_color(theme.warning)
                        .child(
                            Message::new("result-truncated-badge")
                                .arg("count", count)
                                .render(i18n),
                        ),
                )
            })
            .child(div().flex_1())
            .child(
                div()
                    .id("copy-all")
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|this| this.bg(theme.row_hover).text_color(theme.foreground))
                    .when(self.copied, |this| this.text_color(theme.success))
                    .child(i18n.tr(if self.copied {
                        "result-copied"
                    } else {
                        "action-copy-all"
                    }))
                    .on_click(cx.listener(|this, _, _, cx| this.copy_all(cx))),
            )
    }

    fn render_header(&self, theme: &Theme) -> impl IntoElement {
        let layout = &self.layout;
        div()
            .flex()
            .flex_none()
            .w_full()
            .h(px(HEADER_HEIGHT))
            .bg(theme.table_header)
            .border_b_1()
            .border_color(theme.border)
            // The gutter heading stays empty: row numbers explain themselves.
            .child(
                lane(layout.gutter, true)
                    .border_r_1()
                    .border_color(theme.border),
            )
            .children(
                self.result
                    .columns
                    .iter()
                    .zip(&layout.columns)
                    .enumerate()
                    .map(|(col, (name, column))| {
                        let type_name = self.result.column_types.get(col).cloned();
                        lane(column.width, column.numeric)
                            .flex()
                            .flex_col()
                            .justify_center()
                            // Headings sit over their values: numbers right, text left.
                            .when(column.numeric, |this| this.items_end())
                            .border_r_1()
                            .border_color(theme.grid_line)
                            .child(
                                div()
                                    .truncate()
                                    .text_color(theme.foreground)
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(SharedString::from(name.clone())),
                            )
                            .children(type_name.map(|type_name| {
                                div()
                                    .truncate()
                                    .text_size(px(TYPE_TEXT_SIZE))
                                    .text_color(theme.muted_foreground)
                                    .child(SharedString::from(type_name))
                            }))
                    }),
            )
    }

    fn render_rows(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let (result, layout, selected) = (self.result.clone(), self.layout.clone(), self.selected);
        let list = cx.entity().downgrade();
        let focus = self.focus_handle.clone();
        uniform_list("result-rows", result.rows.len(), move |range, _, _| {
            range
                .map(|row| {
                    let row_selected = selected.is_some_and(|(r, _)| r == row);
                    div()
                        .flex()
                        .w_full()
                        .h(px(ROW_HEIGHT))
                        .border_b_1()
                        .border_color(theme.grid_line)
                        .when(row_selected, |this| this.bg(theme.selection))
                        .when(!row_selected, |this| {
                            this.hover(|this| this.bg(theme.row_hover))
                        })
                        .child(
                            lane(layout.gutter, true)
                                .flex()
                                .items_center()
                                .justify_end()
                                .border_r_1()
                                .border_color(theme.border)
                                .text_color(if row_selected {
                                    theme.accent
                                } else {
                                    theme.muted_foreground
                                })
                                .child(SharedString::from((row + 1).to_string())),
                        )
                        .children(
                            result.rows[row]
                                .iter()
                                .zip(&layout.columns)
                                .enumerate()
                                .map(|(col, (value, column))| {
                                    let (list, focus) = (list.clone(), focus.clone());
                                    let cell_selected = selected == Some((row, col));
                                    lane(column.width, column.numeric)
                                        .id(("cell", row * layout.columns.len() + col))
                                        .relative()
                                        .flex()
                                        .items_center()
                                        .when(column.numeric, |this| this.justify_end())
                                        .border_r_1()
                                        .border_color(theme.grid_line)
                                        .child(cell_content(value.as_deref(), column, &theme))
                                        // An overlay, so selecting never shifts text.
                                        .when(cell_selected, |this| {
                                            this.child(
                                                div()
                                                    .absolute()
                                                    .top_0()
                                                    .left_0()
                                                    .size_full()
                                                    .border_1()
                                                    .border_color(theme.accent),
                                            )
                                        })
                                        .on_click(move |_, window, cx| {
                                            window.focus(&focus);
                                            list.update(cx, |list, cx| list.select(row, col, cx))
                                                .ok();
                                        })
                                }),
                        )
                })
                .collect()
        })
        .track_scroll(self.rows_scroll.clone())
        .flex_1()
    }
}

/// A value as text; NULL and booleans get their own unmistakable look.
fn cell_content(value: Option<&str>, column: &ColumnLayout, theme: &Theme) -> gpui::Div {
    let content = div().truncate();
    match value {
        // NULL must never look like an empty string.
        None => content
            .italic()
            .text_color(theme.muted_foreground)
            .child(NULL_LABEL),
        Some(text) if column.boolean => {
            let (mark, word, color) = match text {
                "t" => ("✓", "true", theme.success),
                "f" => ("✗", "false", theme.muted_foreground),
                other => ("", other, theme.foreground),
            };
            content
                .flex()
                .gap_1()
                .child(div().text_color(color).child(mark))
                .child(word.to_string())
        }
        Some(text) => content.child(SharedString::from(text.to_string())),
    }
}

/// One column lane: fixed width, inset text, clipped at its edge.
fn lane(width: f32, right_aligned: bool) -> gpui::Div {
    div()
        .w(px(width))
        .flex_none()
        .px_3()
        .overflow_hidden()
        .when(right_aligned, |this| this.text_right())
}

impl Focusable for ResultList {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ResultList {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::from_appearance(window.appearance());
        let i18n = cx.global::<I18n>().clone();
        let total = self.layout.total;

        // Scrollbars read the last layout; the first frame has none yet.
        if self.columns_scroll.bounds().size.width <= px(0.) {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }

        let mut columns = div()
            .id("result-columns")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_x_scroll()
            .track_scroll(&self.columns_scroll);
        // Vertical wheel scrolls rows only; Shift+wheel scrolls columns.
        columns.style().restrict_scroll_to_axis = Some(true);

        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::copy_cell))
            // Keep the scrollbars in step with wheel scrolling and drags.
            .on_scroll_wheel(cx.listener(|_, _, _, cx| cx.notify()))
            .on_mouse_move(cx.listener(Self::on_drag_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.end_drag(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.end_drag(cx)),
            )
            .flex()
            .flex_col()
            .size_full()
            .border_1()
            .border_color(if self.focus_handle.is_focused(window) {
                theme.accent
            } else {
                theme.border
            })
            .bg(theme.background)
            .child(self.render_bar(&i18n, &theme, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .text_size(px(TEXT_SIZE))
                    .font_family("Consolas")
                    .child(
                        columns.child(
                            div()
                                .flex()
                                .flex_col()
                                .h_full()
                                .min_w_full()
                                .w(px(total))
                                .child(self.render_header(&theme))
                                .child(self.render_rows(theme, cx)),
                        ),
                    )
                    // The vertical bar runs beside the rows, below the header.
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_none()
                            .child(
                                div()
                                    .h(px(HEADER_HEIGHT))
                                    .w(px(SCROLLBAR))
                                    .bg(theme.table_header)
                                    .border_b_1()
                                    .border_l_1()
                                    .border_color(theme.border),
                            )
                            .child(div().flex_1().child(self.render_scrollbar(
                                Axis::Vertical,
                                &theme,
                                cx,
                            ))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .child(self.render_scrollbar(Axis::Horizontal, &theme, cx))
                    // The corner where the two bars meet.
                    .child(
                        div()
                            .size(px(SCROLLBAR))
                            .bg(theme.table_header)
                            .border_t_1()
                            .border_l_1()
                            .border_color(theme.grid_line),
                    ),
            )
    }
}
