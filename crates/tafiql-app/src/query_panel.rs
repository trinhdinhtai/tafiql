//! The basic SQL editor and its results (user stories 10–12).
//!
//! The statement runs on the background tokio runtime; at most
//! [`DEFAULT_ROW_CAP`] rows come back and render in a simple virtualized
//! list (the real Result Grid is T5). Errors show inline under the editor.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    actions, div, prelude::*, px, Animation, AnimationExt, App, Context, Entity, KeyBinding, Task,
    Window,
};
use gpui_tokio_bridge::Tokio;
use tafiql_core::{line_and_column, QueryError, QueryResult, StatementKind, DEFAULT_ROW_CAP};

use crate::i18n::I18n;
use crate::message::Message;
use crate::profile_panel::{button, ProfilePanel};
use crate::result_list::ResultList;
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
        result: Arc<QueryResult>,
        elapsed: Duration,
    },
    /// One message per line: the error, then where, then any hint.
    Failed(Vec<Message>),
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
    list: Option<Entity<ResultList>>,
    running: bool,
    /// The run outlasted [`LOADING_DELAY`]: show the loading indicator.
    slow: bool,
    _run_task: Option<Task<()>>,
    _slow_task: Option<Task<()>>,
}

impl QueryPanel {
    pub fn new(profiles: Entity<ProfilePanel>, cx: &mut Context<Self>) -> Self {
        Self {
            profiles,
            editor: cx.new(|cx| TextInput::new("editor-placeholder", cx).multiline()),
            outcome: Outcome::Idle,
            list: None,
            running: false,
            slow: false,
            _run_task: None,
            _slow_task: None,
        }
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
            self.list = None;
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
                let result = connection.run(&sql, DEFAULT_ROW_CAP).await;
                (result, started.elapsed())
            }
        });
        self._run_task = Some(cx.spawn(async move |this, cx| {
            let outcome = running.await;
            this.update(cx, |this, cx| {
                this.running = false;
                this.slow = false;
                this._slow_task = None;
                // The old rows are swapped out only now, in one step.
                this.list = None;
                this.outcome =
                    match outcome {
                        Ok((Ok(result), elapsed)) => {
                            let result = Arc::new(result);
                            if !result.columns.is_empty() {
                                let result = result.clone();
                                let list = cx.new(|cx| ResultList::new(result, cx));
                                // "Copy all" lives here and follows the list's state.
                                cx.observe(&list, |_, _, cx| cx.notify()).detach();
                                this.list = Some(list);
                            }
                            Outcome::Done { result, elapsed }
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
    pub fn status(&self) -> Option<ResultStatus> {
        let Outcome::Done { result, elapsed } = &self.outcome else {
            return None;
        };
        let outcome = match result.rows_affected {
            Some(count) => ResultOutcome::Affected(count),
            None if result.columns.is_empty() => ResultOutcome::Executed,
            None => ResultOutcome::Rows {
                count: result.rows.len(),
                truncated: result.truncated,
            },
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
        let list = self.list.clone()?;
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
    fn render_results(&self, theme: &Theme) -> Option<impl IntoElement> {
        if self.list.is_none() && !self.slow {
            return None;
        }
        Some(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .children(self.list.clone().map(|list| {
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
