//! The Cell Viewer (user stories 20–21): one value in full, over the whole
//! window. JSON is pretty-printed and bytea shown as a hex dump, with the
//! raw text a click away. Esc, the close button or a click on the backdrop
//! dismisses it.

use gpui::{
    actions, div, prelude::*, px, relative, rgba, App, ClipboardItem, Context, DismissEvent,
    EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding, MouseButton, SharedString,
    Window,
};
use tafiql_core::ValueKind;

use crate::i18n::I18n;
use crate::message::Message;
use crate::result_grid::CellContent;
use crate::theme::Theme;

actions!(cell_viewer, [CloseViewer]);

const CONTEXT: &str = "CellViewer";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", CloseViewer, Some(CONTEXT))]);
}

/// More text than this is not laid out: the rest is a "Copy" away.
const MAX_SHOWN_CHARS: usize = 100_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Pretty JSON or the hex dump.
    Formatted,
    Raw,
}

pub struct CellViewer {
    cell: CellContent,
    /// The value pretty-printed (JSON) or dumped (bytea), when it can be.
    formatted: Option<String>,
    mode: Mode,
    copied: bool,
    focus_handle: FocusHandle,
}

impl EventEmitter<DismissEvent> for CellViewer {}

impl CellViewer {
    pub fn new(cell: CellContent, cx: &mut Context<Self>) -> Self {
        let formatted = cell.value.as_deref().and_then(|v| cell.kind.formatted(v));
        Self {
            mode: if formatted.is_some() {
                Mode::Formatted
            } else {
                Mode::Raw
            },
            formatted,
            cell,
            copied: false,
            focus_handle: cx.focus_handle(),
        }
    }

    fn close(&mut self, _: &CloseViewer, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }

    fn shown(&self) -> Option<&str> {
        match self.mode {
            Mode::Formatted => self.formatted.as_deref(),
            Mode::Raw => self.cell.value.as_deref(),
        }
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.shown() {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
            self.copied = true;
            cx.notify();
        }
    }

    fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        self.mode = mode;
        self.copied = false;
        cx.notify();
    }
}

impl Focusable for CellViewer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// A small text button; `active` marks the mode on show.
fn tool(id: &'static str, label: String, active: bool, theme: &Theme) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px_2()
        .py_0p5()
        .rounded_sm()
        .cursor_pointer()
        .text_color(if active {
            theme.foreground
        } else {
            theme.muted_foreground
        })
        .when(active, |this| this.bg(theme.row_hover))
        .hover(|this| this.bg(theme.row_hover).text_color(theme.foreground))
        .child(label)
}

impl Render for CellViewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::from_appearance(window.appearance());
        let i18n = cx.global::<I18n>().clone();
        let formatted_label = if self.cell.kind == ValueKind::Bytea {
            "viewer-hex"
        } else {
            "viewer-json"
        };
        let (body, clipped) = match self.shown() {
            None => (None, None),
            Some(text) => match text.char_indices().nth(MAX_SHOWN_CHARS) {
                Some((end, _)) => (Some(text[..end].to_string()), Some(MAX_SHOWN_CHARS)),
                None => (Some(text.to_string()), None),
            },
        };

        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .text_size(px(12.))
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.foreground)
                    .child(self.cell.column.clone()),
            )
            .child(
                div().text_color(theme.muted_foreground).child(
                    Message::new("viewer-subtitle")
                        .arg("type", self.cell.type_name.to_string())
                        .arg("row", self.cell.row)
                        .render(&i18n),
                ),
            )
            .child(div().flex_1())
            .when(self.formatted.is_some(), |this| {
                this.child(
                    tool(
                        "viewer-formatted",
                        i18n.tr(formatted_label),
                        self.mode == Mode::Formatted,
                        &theme,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.set_mode(Mode::Formatted, cx))),
                )
                .child(
                    tool(
                        "viewer-raw",
                        i18n.tr("viewer-text"),
                        self.mode == Mode::Raw,
                        &theme,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.set_mode(Mode::Raw, cx))),
                )
            })
            .when(self.cell.value.is_some(), |this| {
                this.child(
                    tool(
                        "viewer-copy",
                        i18n.tr(if self.copied {
                            "result-copied"
                        } else {
                            "viewer-copy"
                        }),
                        false,
                        &theme,
                    )
                    .when(self.copied, |this| this.text_color(theme.success))
                    .on_click(cx.listener(|this, _, _, cx| this.copy(cx))),
                )
            })
            .child(
                tool("viewer-close", "✕".into(), false, &theme)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
            );

        let content = div()
            .id("viewer-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_3()
            .font_family("Consolas")
            .text_size(px(12.))
            .map(|this| match body {
                // NULL is a fact about the value, not an empty one.
                None => this
                    .italic()
                    .text_color(theme.muted_foreground)
                    .child(i18n.tr("viewer-null")),
                Some(text) if text.is_empty() => this
                    .italic()
                    .text_color(theme.muted_foreground)
                    .child(i18n.tr("viewer-empty")),
                Some(text) => this
                    .text_color(theme.foreground)
                    .when(self.mode == Mode::Formatted, |this| {
                        this.whitespace_nowrap()
                    })
                    .child(SharedString::from(text)),
            });

        div()
            .id("cell-viewer-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x00000073))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| cx.emit(DismissEvent)),
            )
            .child(
                div()
                    .key_context(CONTEXT)
                    .track_focus(&self.focus_handle)
                    .on_action(cx.listener(Self::close))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .flex()
                    .flex_col()
                    .w(relative(0.6))
                    .min_w(px(420.))
                    .max_h(relative(0.75))
                    .bg(theme.panel)
                    .border_1()
                    .border_color(theme.border)
                    .rounded_md()
                    .shadow_lg()
                    .child(header)
                    .child(content)
                    .children(clipped.map(|count| {
                        div()
                            .flex_none()
                            .px_3()
                            .py_1()
                            .border_t_1()
                            .border_color(theme.border)
                            .text_size(px(11.))
                            .text_color(theme.muted_foreground)
                            .child(
                                Message::new("viewer-clipped")
                                    .arg("count", count)
                                    .render(&i18n),
                            )
                    })),
            )
    }
}
