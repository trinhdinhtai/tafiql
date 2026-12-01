//! The basic SQL editor and its results (user stories 10–12).
//!
//! The statement runs on the background tokio runtime; at most
//! [`DEFAULT_ROW_CAP`] rows come back and render in a simple virtualized
//! list (the real Result Grid is T5). Errors show inline under the editor.

use std::sync::Arc;
use std::time::Instant;

use gpui::{
    actions, div, prelude::*, px, uniform_list, App, Context, Entity, FontWeight, KeyBinding,
    SharedString, Task, UniformListScrollHandle, Window,
};
use gpui_tokio_bridge::Tokio;
use tafiql_core::{Connection, QueryError, QueryResult, StatementKind, DEFAULT_ROW_CAP};

use crate::i18n::I18n;
use crate::message::Message;
use crate::profile_panel::{button, ProfilePanel};
use crate::text_input::TextInput;
use crate::theme::Theme;

actions!(query, [RunQuery]);

/// Run the editor's statement with Ctrl+Enter (Cmd+Enter on macOS) or F5.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("secondary-enter", RunQuery, None),
        KeyBinding::new("f5", RunQuery, None),
    ]);
}

const ROW_HEIGHT: f32 = 24.;
const MIN_COLUMN_WIDTH: f32 = 56.;
const MAX_COLUMN_WIDTH: f32 = 360.;
/// Advance of one Consolas character at the grid's 12px text size.
const CHAR_WIDTH: f32 = 6.7;
/// Horizontal padding plus the right border of a cell.
const CELL_PADDING: f32 = 17.;

enum RunState {
    Idle,
    Running,
    Done {
        result: Arc<QueryResult>,
        /// Computed once per result, not per frame.
        widths: Arc<Vec<f32>>,
        elapsed_ms: u128,
    },
    /// One message per line: the error, then where, then any hint.
    Failed(Vec<Message>),
}

pub struct QueryPanel {
    profiles: Entity<ProfilePanel>,
    editor: Entity<TextInput>,
    state: RunState,
    scroll: UniformListScrollHandle,
    _run_task: Option<Task<()>>,
}

impl QueryPanel {
    pub fn new(profiles: Entity<ProfilePanel>, cx: &mut Context<Self>) -> Self {
        Self {
            profiles,
            editor: cx.new(|cx| TextInput::new("editor-placeholder", cx).multiline()),
            state: RunState::Idle,
            scroll: UniformListScrollHandle::new(),
            _run_task: None,
        }
    }

    fn run(&mut self, _: &RunQuery, _: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.state, RunState::Running) {
            return;
        }
        let sql = self.editor.read(cx).text().to_string();
        if sql.trim().is_empty() {
            return;
        }
        let Some(connection) = self.profiles.read(cx).connection() else {
            self.state = RunState::Failed(vec![Message::new("error-not-connected")]);
            cx.notify();
            return;
        };

        self.state = RunState::Running;
        let running = Tokio::spawn(cx, {
            let sql = sql.clone();
            async move {
                let started = Instant::now();
                let result = connection.run(&sql, DEFAULT_ROW_CAP).await;
                (result, started.elapsed().as_millis())
            }
        });
        self._run_task = Some(cx.spawn(async move |this, cx| {
            let outcome = running.await;
            this.update(cx, |this, cx| {
                this.state = match outcome {
                    Ok((Ok(result), elapsed_ms)) => RunState::Done {
                        widths: Arc::new(column_widths(&result)),
                        result: Arc::new(result),
                        elapsed_ms,
                    },
                    Ok((Err(e), _)) => RunState::Failed(query_error(&e, &sql)),
                    Err(e) => RunState::Failed(vec![
                        Message::new("error-connection-lost").arg("detail", e)
                    ]),
                };
                this.scroll = UniformListScrollHandle::new();
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn render_summary(&self, i18n: &I18n, theme: &Theme) -> impl IntoElement {
        let line = |text: String, color| {
            div()
                .w_full()
                .text_size(px(12.))
                .text_color(color)
                .child(text)
        };
        let mut summary = div().flex().flex_col().gap_1().min_w_0();
        match &self.state {
            RunState::Idle => {
                summary = summary.child(line(i18n.tr("result-idle"), theme.muted_foreground))
            }
            RunState::Running => {
                summary = summary.child(line(i18n.tr("result-running"), theme.warning))
            }
            RunState::Failed(messages) => {
                for message in messages {
                    summary = summary.child(line(message.render(i18n), theme.danger));
                }
            }
            RunState::Done {
                result, elapsed_ms, ..
            } => {
                let text = match result.rows_affected {
                    Some(count) => Message::new("result-affected").arg("count", count),
                    None if result.columns.is_empty() => Message::new("result-done"),
                    None => Message::new("result-rows").arg("count", result.rows.len()),
                }
                .arg("ms", elapsed_ms)
                .render(i18n);
                summary = summary.child(line(text, theme.muted_foreground));
                if result.truncated {
                    summary = summary.child(line(
                        Message::new("result-truncated")
                            .arg("count", result.rows.len())
                            .render(i18n),
                        theme.warning,
                    ));
                }
            }
        }
        summary
    }

    fn render_rows(&self, theme: &Theme) -> Option<impl IntoElement> {
        let RunState::Done { result, widths, .. } = &self.state else {
            return None;
        };
        if result.columns.is_empty() {
            return None;
        }
        let theme = *theme;
        let total_width: f32 = widths.iter().sum();
        let header = div()
            .flex()
            .flex_none()
            .h(px(ROW_HEIGHT))
            .items_center()
            .bg(theme.panel)
            .border_b_1()
            .border_color(theme.border)
            .font_weight(FontWeight::MEDIUM)
            .children(
                result
                    .columns
                    .iter()
                    .zip(widths.iter())
                    .map(|(name, width)| cell(SharedString::from(name.clone()), *width, &theme)),
            );

        let (rows, row_widths) = (result.clone(), widths.clone());
        let list = uniform_list("result-rows", result.rows.len(), move |range, _, _| {
            range
                .map(|ix| {
                    div()
                        .flex()
                        .w(px(total_width))
                        .h(px(ROW_HEIGHT))
                        .items_center()
                        .border_b_1()
                        .border_color(theme.border)
                        .hover(|this| this.bg(theme.row_hover))
                        .children(rows.rows[ix].iter().zip(row_widths.iter()).map(
                            |(value, width)| {
                                match value {
                                    Some(text) => {
                                        cell(SharedString::from(text.clone()), *width, &theme)
                                    }
                                    // NULL must never look like an empty string.
                                    None => cell("NULL".into(), *width, &theme)
                                        .italic()
                                        .text_color(theme.muted_foreground),
                                }
                            },
                        ))
                })
                .collect()
        })
        .track_scroll(self.scroll.clone())
        .flex_1();

        // Wide results scroll sideways; header and rows share one width.
        Some(
            div()
                .id("result-table")
                .flex_1()
                .min_h_0()
                .border_1()
                .border_color(theme.border)
                .rounded_md()
                .overflow_x_scroll()
                .text_size(px(12.))
                .font_family("Consolas")
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .h_full()
                        .w(px(total_width))
                        .child(header)
                        .child(list),
                ),
        )
    }
}

impl Render for QueryPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::from_appearance(window.appearance());
        let i18n = cx.global::<I18n>().clone();
        let running = matches!(self.state, RunState::Running);

        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .size_full()
            .on_action(cx.listener(Self::run))
            .child(
                div()
                    .id("editor")
                    .max_h(px(280.))
                    .overflow_y_scroll()
                    .child(self.editor.clone()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        button("run", i18n.tr("action-run"), true, &theme)
                            .when(running, |this| this.opacity(0.6))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.run(&RunQuery, window, cx)),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(theme.muted_foreground)
                            .child(i18n.tr("run-hint")),
                    ),
            )
            .child(self.render_summary(&i18n, &theme))
            .children(self.render_rows(&theme))
    }
}

/// One fixed width per column, shared by the header and every row so the
/// columns line up. Sized from the header and the first rows: the font is
/// monospace, so character count is a good enough measure.
fn column_widths(result: &QueryResult) -> Vec<f32> {
    const SAMPLE_ROWS: usize = 200;
    (0..result.columns.len())
        .map(|col| {
            let widest = result
                .rows
                .iter()
                .take(SAMPLE_ROWS)
                .map(|row| row[col].as_deref().map_or(4, |text| text.chars().count()))
                .chain([result.columns[col].chars().count()])
                .max()
                .unwrap_or(0);
            (widest as f32 * CHAR_WIDTH + CELL_PADDING).clamp(MIN_COLUMN_WIDTH, MAX_COLUMN_WIDTH)
        })
        .collect()
}

fn cell(text: SharedString, width: f32, theme: &Theme) -> gpui::Div {
    div()
        .w(px(width))
        .flex_none()
        .px_2()
        .border_r_1()
        .border_color(theme.border)
        .truncate()
        .child(text)
}

/// The error, then where Postgres says it is, then its detail and hint.
fn query_error(error: &QueryError, sql: &str) -> Vec<Message> {
    match error {
        QueryError::ReadOnly { kind } => vec![Message::new(match kind {
            StatementKind::Ddl => "error-read-only-ddl",
            _ => "error-read-only-dml",
        })],
        QueryError::TransactionControl => vec![Message::new("error-transaction-control")],
        QueryError::ConnectionLost(detail) => {
            vec![Message::new("error-connection-lost").arg("detail", detail)]
        }
        QueryError::Database {
            message,
            detail,
            hint,
            position,
            ..
        } => {
            let mut lines = vec![Message::new("error-raw").arg("text", message)];
            if let Some((line, column)) = position.and_then(|p| line_and_column(sql, p)) {
                lines.push(
                    Message::new("error-position")
                        .arg("line", line)
                        .arg("column", column),
                );
            }
            if let Some(detail) = detail {
                lines.push(Message::new("error-raw").arg("text", detail));
            }
            if let Some(hint) = hint {
                lines.push(Message::new("error-hint").arg("hint", hint));
            }
            lines
        }
    }
}

/// 1-based line and column of the 1-based character `position` in `sql`.
fn line_and_column(sql: &str, position: u32) -> Option<(usize, usize)> {
    let before: Vec<char> = sql
        .chars()
        .take(position.checked_sub(1)? as usize)
        .collect();
    let line = before.iter().filter(|c| **c == '\n').count() + 1;
    let column = before.iter().rev().take_while(|c| **c != '\n').count() + 1;
    Some((line, column))
}

#[cfg(test)]
mod tests {
    use super::line_and_column;

    #[test]
    fn positions_map_to_line_and_column() {
        assert_eq!(line_and_column("SELECT x", 8), Some((1, 8)));
        assert_eq!(line_and_column("SELECT\n  *\nFROM nope", 17), Some((3, 6)));
        assert_eq!(line_and_column("x", 0), None);
    }
}
