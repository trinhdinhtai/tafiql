//! The result list shown under the editor until the virtualized Result
//! Grid lands (T5).
//!
//! An IDE-style list per the design guides for dense data: a summary bar
//! (row count, time, truncation), a two-tier header (name, then type), a
//! row-number gutter, hairline row separators, comparable numbers
//! right-aligned, and one fixed lane per column shared by the header and
//! every row. A cell can be selected with the mouse or the arrow keys and
//! copied with Ctrl+C.

use std::sync::Arc;

use gpui::{
    actions, div, prelude::*, px, transparent_black, uniform_list, App, ClipboardItem, Context,
    FocusHandle, Focusable, FontWeight, KeyBinding, ScrollStrategy, SharedString,
    UniformListScrollHandle, Window,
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

pub struct ResultList {
    result: Arc<QueryResult>,
    layout: Arc<ResultLayout>,
    elapsed_ms: u128,
    /// The selected cell as (row, column).
    selected: Option<(usize, usize)>,
    /// The last copy succeeded and nothing changed since: the copy button
    /// says so instead of offering to copy again.
    copied: bool,
    scroll: UniformListScrollHandle,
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
            scroll: UniformListScrollHandle::new(),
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
        self.scroll.scroll_to_item(row, strategy);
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
                            .py_1()
                            .flex()
                            .flex_col()
                            // Headings sit over their values: numbers right, text left.
                            .when(column.numeric, |this| this.items_end())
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
                                        .flex()
                                        .items_center()
                                        .when(column.numeric, |this| this.justify_end())
                                        .border_1()
                                        .border_color(if cell_selected {
                                            theme.accent.into()
                                        } else {
                                            transparent_black()
                                        })
                                        .child(cell_content(value.as_deref(), column, &theme))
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
        .track_scroll(self.scroll.clone())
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
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::copy_cell))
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
                // Wide results scroll sideways; header and rows share one width.
                div()
                    .id("result-table")
                    .flex_1()
                    .min_h_0()
                    .overflow_x_scroll()
                    .text_size(px(TEXT_SIZE))
                    .font_family("Consolas")
                    .child(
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
    }
}
