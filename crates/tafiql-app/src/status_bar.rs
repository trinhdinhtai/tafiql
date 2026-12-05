//! The status bar along the bottom of the window, VS Code style: the live
//! connection on the left, the last statement's outcome on the right.

use std::time::Duration;

use gpui::{div, prelude::*, px, Rgba};

use crate::i18n::I18n;
use crate::message::Message;
use crate::theme::Theme;

const HEIGHT: f32 = 24.;

/// The connection, as the status bar shows it.
pub enum ConnectionStatus {
    Disconnected,
    Connecting {
        profile: String,
    },
    Connected {
        profile: String,
        user: String,
        host: String,
        port: u16,
        read_only: bool,
    },
    /// The panel on the left holds the full, actionable error.
    Failed,
}

/// The last finished statement, as the status bar shows it.
pub struct ResultStatus {
    pub outcome: ResultOutcome,
    pub elapsed: Duration,
    /// Another statement is running; this outcome is the previous one.
    pub stale: bool,
}

pub enum ResultOutcome {
    /// Rows held whole: a capped result. Cutting off at the row cap is
    /// noted above the grid.
    Rows(u64),
    /// A windowed result: its exact length once known, else its Row
    /// Estimate.
    Windowed {
        len: Option<u64>,
        estimate: Option<u64>,
    },
    Affected(u64),
    Executed,
}

pub fn render(
    connection: ConnectionStatus,
    result: Option<ResultStatus>,
    i18n: &I18n,
    theme: &Theme,
) -> impl IntoElement {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_4()
        .h(px(HEIGHT))
        .px_3()
        .bg(theme.table_header)
        .border_t_1()
        .border_color(theme.border)
        .text_size(px(12.))
        .text_color(theme.muted_foreground)
        .child(render_connection(connection, i18n, theme))
        .child(div().flex_1())
        .children(result.map(|result| render_result(result, i18n)))
}

fn render_connection(connection: ConnectionStatus, i18n: &I18n, theme: &Theme) -> impl IntoElement {
    let (color, text, read_only): (Rgba, String, bool) = match connection {
        ConnectionStatus::Disconnected => (
            theme.muted_foreground,
            i18n.tr("status-disconnected"),
            false,
        ),
        ConnectionStatus::Connecting { profile } => (
            theme.warning,
            Message::new("status-connecting")
                .arg("profile", profile)
                .render(i18n),
            false,
        ),
        ConnectionStatus::Connected {
            profile,
            user,
            host,
            port,
            read_only,
        } => (
            theme.success,
            Message::new("status-bar-connected")
                .arg("profile", profile)
                .arg("user", user)
                .arg("host", host)
                .arg("port", port)
                .render(i18n),
            read_only,
        ),
        ConnectionStatus::Failed => (theme.danger, i18n.tr("status-bar-failed"), false),
    };
    div()
        .flex()
        .items_center()
        .gap_2()
        .min_w_0()
        .child(div().size(px(7.)).flex_none().rounded_full().bg(color))
        .child(div().truncate().child(text))
        .when(read_only, |this| {
            this.child(
                div()
                    .flex_none()
                    .px_1p5()
                    .rounded_sm()
                    .bg(theme.warning_background)
                    .text_color(theme.warning)
                    .child(i18n.tr("status-read-only")),
            )
        })
}

fn render_result(result: ResultStatus, i18n: &I18n) -> impl IntoElement {
    let elapsed = Message::new("result-elapsed")
        .arg("ms", i18n.milliseconds(result.elapsed))
        .render(i18n);
    let mut items = div()
        .flex()
        .flex_none()
        .items_center()
        .gap_4()
        // While the next statement runs, the previous outcome stays, faded.
        .when(result.stale, |this| this.opacity(0.5));
    match result.outcome {
        ResultOutcome::Rows(count)
        | ResultOutcome::Windowed {
            len: Some(count), ..
        } => {
            items = items.child(
                Message::new("result-row-count")
                    .arg("count", i18n.count(count))
                    .render(i18n),
            );
        }
        ResultOutcome::Windowed {
            len: None,
            estimate,
        } => {
            items = items.children(estimate.map(|count| {
                Message::new("result-row-estimate")
                    .arg("count", i18n.count(count))
                    .render(i18n)
            }));
        }
        ResultOutcome::Affected(count) => {
            items = items.child(
                Message::new("status-affected")
                    .arg("count", count)
                    .render(i18n),
            );
        }
        ResultOutcome::Executed => items = items.child(i18n.tr("status-executed")),
    }
    items.child(elapsed)
}
