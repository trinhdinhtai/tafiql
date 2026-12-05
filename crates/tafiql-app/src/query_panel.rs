//! The basic SQL editor and its results (user stories 10–12).
//!
//! The statement runs on the background tokio runtime and its rows show in
//! the Result Grid: windowed when the statement orders a whole table by a
//! unique key, else at most [`DEFAULT_ROW_CAP`] rows with a notice when cut
//! off. Errors show inline under the editor.
//!
//! Setting `TAFIQL_SIMULATED` opens the simulated 10M-row table at start,
//! no database needed: the manual check for scrolling a Large Table.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    actions, div, prelude::*, px, Animation, AnimationExt, App, Context, DismissEvent, Entity,
    Focusable, KeyBinding, Rgba, Subscription, Task, Window,
};
use gpui_tokio_bridge::Tokio;
use tafiql_core::{
    line_and_column, open_query, Opened, QueryError, QueryResult, SimulatedSource, StatementKind,
    WindowedTable, DEFAULT_ROW_CAP,
};

use crate::cell_viewer::CellViewer;
use crate::i18n::I18n;
use crate::message::Message;
use crate::profile_panel::{button, ProfilePanel};
use crate::result_grid::{OpenCellEvent, ResultGrid};
use crate::status_bar::{ResultOutcome, ResultStatus};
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

/// What the last finished run produced.
enum Outcome {
    Idle,
    Done {
        /// The rows, for a statement that ran; `None` when the result is
        /// windowed and the grid holds it.
        result: Option<Arc<QueryResult>>,
        elapsed: Duration,
    },
    /// One message per line: the error, then where, then any hint.
    Failed(Vec<Message>),
}

/// Where focus goes once the window is at hand.
enum FocusTarget {
    /// A Cell Viewer that just opened.
    Viewer,
    /// Back to the grid when the viewer closes.
    Grid,
}

/// A run shorter than this never shows a loading indicator: flashing one
/// for a 3 ms query is flicker, not feedback.
const LOADING_DELAY: Duration = Duration::from_millis(150);

pub struct QueryPanel {
    profiles: Entity<ProfilePanel>,
    editor: Entity<TextInput>,
    outcome: Outcome,
    /// The rows of the last result that had columns. Kept while the next
    /// statement runs, so the area never empties and refills.
    grid: Option<Entity<ResultGrid>>,
    /// A value open in the Cell Viewer, drawn over the whole window.
    viewer: Option<Entity<CellViewer>>,
    running: bool,
    /// The run outlasted [`LOADING_DELAY`]: show the loading indicator.
    slow: bool,
    _run_task: Option<Task<()>>,
    _slow_task: Option<Task<()>>,
    /// Focus moves at the next render, which has the window.
    pending_focus: Option<FocusTarget>,
    _grid_subscriptions: Vec<Subscription>,
    _viewer_subscription: Option<Subscription>,
}

impl QueryPanel {
    pub fn new(profiles: Entity<ProfilePanel>, cx: &mut Context<Self>) -> Self {
        let mut panel = Self {
            profiles,
            editor: cx.new(|cx| TextInput::new("editor-placeholder", cx).multiline()),
            outcome: Outcome::Idle,
            grid: None,
            viewer: None,
            running: false,
            slow: false,
            _run_task: None,
            _slow_task: None,
            pending_focus: None,
            _grid_subscriptions: Vec::new(),
            _viewer_subscription: None,
        };
        if std::env::var_os("TAFIQL_SIMULATED").is_some() {
            panel.open_simulated(cx);
        }
        panel
    }

    /// Open the simulated 10M-row table, as a windowed result.
    fn open_simulated(&mut self, cx: &mut Context<Self>) {
        let opening = Tokio::spawn(cx, async {
            let started = Instant::now();
            let source = Arc::new(SimulatedSource::ten_million_rows());
            let table = WindowedTable::open(source, &SimulatedSource::table()).await;
            (table, started.elapsed())
        });
        self._run_task = Some(cx.spawn(async move |this, cx| {
            if let Ok((Ok(table), elapsed)) = opening.await {
                this.update(cx, |this, cx| {
                    let grid = cx.new(|cx| ResultGrid::windowed(table, cx));
                    this.show_grid(grid, cx);
                    this.outcome = Outcome::Done {
                        result: None,
                        elapsed,
                    };
                    cx.notify();
                })
                .ok();
            }
        }));
    }

    /// Show `grid` under the editor, following its state and its requests
    /// to open a value.
    fn show_grid(&mut self, grid: Entity<ResultGrid>, cx: &mut Context<Self>) {
        self._grid_subscriptions = vec![
            // "Copy all", the notices and the status bar follow the grid.
            cx.observe(&grid, |_, _, cx| cx.notify()),
            cx.subscribe(&grid, |this, _, OpenCellEvent(cell), cx| {
                let viewer = cx.new(|cx| CellViewer::new(cell.clone(), cx));
                this._viewer_subscription =
                    Some(cx.subscribe(&viewer, |this, _, _: &DismissEvent, cx| {
                        this.viewer = None;
                        this._viewer_subscription = None;
                        this.pending_focus = Some(FocusTarget::Grid);
                        cx.notify();
                    }));
                this.viewer = Some(viewer);
                this.pending_focus = Some(FocusTarget::Viewer);
                cx.notify();
            }),
        ];
        self.grid = Some(grid);
    }

    /// The Cell Viewer, when a value is open in it.
    pub fn viewer(&self) -> Option<Entity<CellViewer>> {
        self.viewer.clone()
    }

    fn run(&mut self, _: &RunQuery, _: &mut Window, cx: &mut Context<Self>) {
        if self.running {
            return;
        }
        let sql = self.editor.read(cx).text().to_string();
        if sql.trim().is_empty() {
            return;
        }
        let Some(connection) = self.profiles.read(cx).connection() else {
            self.outcome = Outcome::Failed(vec![Message::new("error-not-connected")]);
            self.grid = None;
            cx.notify();
            return;
        };

        self.running = true;
        self.slow = false;
        self._slow_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LOADING_DELAY).await;
            this.update(cx, |this, cx| {
                if this.running {
                    this.slow = true;
                    cx.notify();
                }
            })
            .ok();
        }));
        let running = Tokio::spawn(cx, {
            let sql = sql.clone();
            async move {
                let started = Instant::now();
                let opened = open_query(connection, &sql, DEFAULT_ROW_CAP).await;
                (opened, started.elapsed())
            }
        });
        self._run_task = Some(cx.spawn(async move |this, cx| {
            let outcome = running.await;
            this.update(cx, |this, cx| {
                this.running = false;
                this.slow = false;
                this._slow_task = None;
                // The old rows are swapped out only now, in one step.
                this.grid = None;
                this._grid_subscriptions.clear();
                this.outcome =
                    match outcome {
                        Ok((Ok(Opened::Rows(result)), elapsed)) => {
                            let result = Arc::new(result);
                            if !result.columns.is_empty() {
                                let rows = result.clone();
                                let grid = cx.new(|cx| ResultGrid::capped(rows, cx));
                                this.show_grid(grid, cx);
                            }
                            Outcome::Done {
                                result: Some(result),
                                elapsed,
                            }
                        }
                        Ok((Ok(Opened::Windowed(table)), elapsed)) => {
                            let grid = cx.new(|cx| ResultGrid::windowed(table, cx));
                            this.show_grid(grid, cx);
                            Outcome::Done {
                                result: None,
                                elapsed,
                            }
                        }
                        Ok((Err(e), _)) => Outcome::Failed(query_error(&e, &sql)),
                        Err(e) => Outcome::Failed(vec![
                            Message::new("error-connection-lost").arg("detail", e)
                        ]),
                    };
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
        // While a statement runs, the previous outcome stays, dimmed.
        let mut summary = div()
            .flex()
            .flex_col()
            .gap_1()
            .min_w_0()
            .when(self.running, |this| this.opacity(DIMMED));
        match &self.outcome {
            Outcome::Idle => {
                summary = summary.child(line(i18n.tr("result-idle"), theme.muted_foreground))
            }
            Outcome::Failed(messages) => {
                for message in messages {
                    summary = summary.child(line(message.render(i18n), theme.danger));
                }
            }
            // The status bar reports a successful run.
            Outcome::Done { .. } => {}
        }
        summary
    }

    /// The last successful statement, for the status bar.
    pub fn status(&self, cx: &App) -> Option<ResultStatus> {
        let Outcome::Done { result, elapsed } = &self.outcome else {
            return None;
        };
        let outcome = match result {
            Some(result) => match result.rows_affected {
                Some(count) => ResultOutcome::Affected(count),
                None if result.columns.is_empty() => ResultOutcome::Executed,
                None => ResultOutcome::Rows(result.rows.len() as u64),
            },
            None => {
                let (len, estimate) = self
                    .grid
                    .as_ref()
                    .and_then(|grid| grid.read(cx).windowed_len())
                    .unwrap_or_default();
                ResultOutcome::Windowed { len, estimate }
            }
        };
        Some(ResultStatus {
            outcome,
            elapsed: *elapsed,
            stale: self.running,
        })
    }

    /// "Copy all" beside Run, while there are rows to copy.
    fn render_copy_all(
        &self,
        i18n: &I18n,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let list = self.grid.clone()?;
        if !list.read(cx).can_copy_all() {
            return None;
        }
        let copied = list.read(cx).copied();
        Some(
            div()
                .id("copy-all")
                .px_2()
                .py_1()
                .rounded_md()
                .text_size(px(12.))
                .cursor_pointer()
                .text_color(if copied {
                    theme.success
                } else {
                    theme.muted_foreground
                })
                .hover(|this| this.bg(theme.row_hover).text_color(theme.foreground))
                .child(i18n.tr(if copied {
                    "result-copied"
                } else {
                    "action-copy-all"
                }))
                .on_click(move |_, _, cx| list.update(cx, |list, cx| list.copy_all(cx))),
        )
    }

    /// The rows (dimmed while the next statement runs), with the loading
    /// indicator centered over them once a run is slow.
    /// A strip above the grid: why rows stop at the cap, or why a window
    /// could not be loaded.
    fn render_notice(&self, i18n: &I18n, theme: &Theme, cx: &App) -> Option<impl IntoElement> {
        let grid = self.grid.as_ref()?.read(cx);
        let (text, color, background): (String, Rgba, Rgba) = if let Some(error) = grid.error() {
            (
                Message::new("result-fetch-error")
                    .arg("detail", error)
                    .render(i18n),
                theme.danger,
                theme.panel,
            )
        } else if grid.truncated() {
            (
                Message::new("result-truncated-notice")
                    .arg("count", i18n.count(DEFAULT_ROW_CAP as u64))
                    .render(i18n),
                theme.warning,
                theme.warning_background,
            )
        } else {
            return None;
        };
        Some(
            div()
                .flex_none()
                .px_3()
                .py_1p5()
                .bg(background)
                .text_color(color)
                .text_size(px(12.))
                .when(self.running, |this| this.opacity(DIMMED))
                .child(text),
        )
    }

    fn render_results(&self, theme: &Theme) -> Option<impl IntoElement> {
        if self.grid.is_none() && !self.slow {
            return None;
        }
        Some(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .children(self.grid.clone().map(|list| {
                    div()
                        .size_full()
                        .when(self.running, |this| this.opacity(DIMMED))
                        .child(list)
                }))
                .when(self.slow, |this| {
                    this.child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(loading_dots(theme)),
                    )
                }),
        )
    }
}

/// How faded the previous outcome is while the next statement runs.
const DIMMED: f32 = 0.45;

/// Three dots pulsing in turn: the loading indicator.
fn loading_dots(theme: &Theme) -> impl IntoElement {
    const CYCLE: Duration = Duration::from_millis(900);
    div().flex().gap_1().children((0..3usize).map(|dot| {
        div()
            .size(px(5.))
            .rounded_full()
            .bg(theme.muted_foreground)
            .with_animation(
                ("loading-dot", dot),
                Animation::new(CYCLE).repeat(),
                move |this, progress| {
                    // Each dot peaks a third of a cycle after the last.
                    let phase = (progress - dot as f32 / 3.).rem_euclid(1.);
                    this.opacity(0.25 + 0.75 * (1. - (phase * 2. - 1.).abs()))
                },
            )
    }))
}

impl Render for QueryPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::from_appearance(window.appearance());
        let i18n = cx.global::<I18n>().clone();
        let running = self.running;
        let focus = match self.pending_focus.take() {
            Some(FocusTarget::Viewer) => self.viewer.as_ref().map(|v| v.focus_handle(cx)),
            Some(FocusTarget::Grid) => self.grid.as_ref().map(|g| g.focus_handle(cx)),
            None => None,
        };
        if let Some(focus) = focus {
            window.focus(&focus);
        }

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
                    )
                    .child(div().flex_1())
                    .children(self.render_copy_all(&i18n, &theme, cx)),
            )
            .child(self.render_summary(&i18n, &theme))
            .children(self.render_notice(&i18n, &theme, cx))
            .children(self.render_results(&theme))
    }
}

/// The error, then where Postgres says it is, then its detail and hint.
fn query_error(error: &QueryError, sql: &str) -> Vec<Message> {
    match error {
        QueryError::ReadOnly { kind } => vec![Message::new(match kind {
            StatementKind::Ddl => "error-read-only-ddl",
            _ => "error-read-only-dml",
        })],
        QueryError::TransactionControl => vec![Message::new("error-transaction-control")],
        QueryError::MultipleStatements => vec![Message::new("error-multiple-statements")],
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
