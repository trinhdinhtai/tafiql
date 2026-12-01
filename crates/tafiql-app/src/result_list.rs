//! The simple result list shown under the editor until the virtualized
//! Result Grid lands (T5).
//!
//! Layout follows the design guides for dense data: a quiet header band,
//! hairline row separators instead of a cell lattice, a row-number gutter,
//! comparable numbers right-aligned, and one fixed lane per column shared
//! by the header and every row so columns stay aligned while rows
//! virtualize.

use std::sync::Arc;

use gpui::{div, prelude::*, px, uniform_list, FontWeight, SharedString, UniformListScrollHandle};
use tafiql_core::QueryResult;

use crate::theme::Theme;

/// Compact table row (design guides, "Density tiers": tables ~26px).
const ROW_HEIGHT: f32 = 26.;
const TEXT_SIZE: f32 = 12.;
/// Advance of one monospace character at [`TEXT_SIZE`].
const CHAR_WIDTH: f32 = 7.2;
/// Leading plus trailing cell inset.
const CELL_INSET: f32 = 24.;
const MIN_COLUMN_WIDTH: f32 = 64.;
const MAX_COLUMN_WIDTH: f32 = 360.;
/// Rows sampled to size columns: enough to be representative, cheap enough
/// to run once per result.
const SAMPLE_ROWS: usize = 200;
const NULL_LABEL: &str = "NULL";

struct ColumnLayout {
    width: f32,
    /// Every sampled value is a number, so the column is right-aligned.
    numeric: bool,
}

/// Column lanes for one result, measured once when the result arrives.
pub struct ResultLayout {
    gutter: f32,
    columns: Vec<ColumnLayout>,
    total: f32,
}

impl ResultLayout {
    pub fn measure(result: &QueryResult) -> Self {
        let sample = &result.rows[..result.rows.len().min(SAMPLE_ROWS)];
        let columns: Vec<ColumnLayout> = result
            .columns
            .iter()
            .enumerate()
            .map(|(col, name)| {
                let widest = sample
                    .iter()
                    .map(|row| row[col].as_deref().unwrap_or(NULL_LABEL).chars().count())
                    .chain([name.chars().count()])
                    .max()
                    .unwrap_or(0);
                let mut values = sample.iter().filter_map(|row| row[col].as_deref());
                let numeric = values.clone().next().is_some()
                    && values.all(|value| value.parse::<f64>().is_ok());
                ColumnLayout {
                    width: chars_to_width(widest).clamp(MIN_COLUMN_WIDTH, MAX_COLUMN_WIDTH),
                    numeric,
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

/// The header band plus virtualized rows, scrolling sideways when wide.
pub fn render(
    result: Arc<QueryResult>,
    layout: Arc<ResultLayout>,
    scroll: UniformListScrollHandle,
    theme: Theme,
) -> impl IntoElement {
    let header = div()
        .flex()
        .flex_none()
        .w_full()
        .h(px(ROW_HEIGHT))
        .items_center()
        .bg(theme.table_header)
        .border_b_1()
        .border_color(theme.border)
        .text_color(theme.muted_foreground)
        .font_weight(FontWeight::MEDIUM)
        // The gutter heading stays empty: row numbers explain themselves.
        .child(lane(layout.gutter, true))
        .children(
            result
                .columns
                .iter()
                .zip(&layout.columns)
                .map(|(name, column)| {
                    lane(column.width, column.numeric).child(SharedString::from(name.clone()))
                }),
        );

    let rows = {
        let (result, layout) = (result.clone(), layout.clone());
        uniform_list("result-rows", result.rows.len(), move |range, _, _| {
            range
                .map(|ix| {
                    div()
                        .id(ix)
                        .flex()
                        .w_full()
                        .h(px(ROW_HEIGHT))
                        .items_center()
                        .border_b_1()
                        .border_color(theme.grid_line)
                        .hover(|this| this.bg(theme.row_hover))
                        .child(
                            lane(layout.gutter, true)
                                .text_color(theme.muted_foreground)
                                .child(SharedString::from((ix + 1).to_string())),
                        )
                        .children(result.rows[ix].iter().zip(&layout.columns).map(
                            |(value, column)| {
                                let lane = lane(column.width, column.numeric);
                                match value {
                                    Some(text) => lane.child(SharedString::from(text.clone())),
                                    // NULL must never look like an empty string.
                                    None => lane
                                        .italic()
                                        .text_color(theme.muted_foreground)
                                        .child(NULL_LABEL),
                                }
                            },
                        ))
                })
                .collect()
        })
        .track_scroll(scroll)
        .flex_1()
    };

    div()
        .id("result-table")
        .flex_1()
        .min_h_0()
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .overflow_x_scroll()
        .text_size(px(TEXT_SIZE))
        .font_family("Consolas")
        .child(
            div()
                .flex()
                .flex_col()
                .h_full()
                .min_w_full()
                .w(px(layout.total))
                .child(header)
                .child(rows),
        )
}

/// One column lane: fixed width, inset text, truncated with an ellipsis.
fn lane(width: f32, right_aligned: bool) -> gpui::Div {
    div()
        .w(px(width))
        .flex_none()
        .px_3()
        .truncate()
        .when(right_aligned, |this| this.text_right())
}
