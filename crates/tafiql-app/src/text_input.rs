//! A minimal text field on core gpui (no gpui-kit, ADR 0002).
//!
//! Adapted from gpui's `input` example: typing goes through
//! [`EntityInputHandler`] so IMEs (Vietnamese Telex included) work.
//! Single-line fields, masked password fields and a multi-line variant for
//! the basic SQL editor share one implementation. Offsets are UTF-8 byte
//! offsets into the content, always on `char` boundaries.

use std::ops::Range;

use gpui::{
    actions, div, fill, point, prelude::*, px, relative, size, App, Bounds, ClipboardItem, Context,
    CursorStyle, ElementId, ElementInputHandler, Entity, EntityInputHandler, FocusHandle,
    Focusable, GlobalElementId, Hsla, KeyBinding, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, ShapedLine, SharedString, Style,
    TextRun, UTF16Selection, UnderlineStyle, Window,
};

use crate::i18n::I18n;
use crate::theme::Theme;

actions!(
    text_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        Newline,
        Paste,
        Cut,
        Copy,
    ]
);

const CONTEXT: &str = "TextInput";
/// The character a masked field shows for each character of its content.
const MASK: char = '•';

/// Key bindings for every [`TextInput`]; call once at startup.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, Some(CONTEXT)),
        KeyBinding::new("delete", Delete, Some(CONTEXT)),
        KeyBinding::new("left", Left, Some(CONTEXT)),
        KeyBinding::new("right", Right, Some(CONTEXT)),
        KeyBinding::new("up", Up, Some(CONTEXT)),
        KeyBinding::new("down", Down, Some(CONTEXT)),
        KeyBinding::new("shift-left", SelectLeft, Some(CONTEXT)),
        KeyBinding::new("shift-right", SelectRight, Some(CONTEXT)),
        KeyBinding::new("secondary-a", SelectAll, Some(CONTEXT)),
        KeyBinding::new("home", Home, Some(CONTEXT)),
        KeyBinding::new("end", End, Some(CONTEXT)),
        KeyBinding::new("enter", Newline, Some(CONTEXT)),
        KeyBinding::new("secondary-v", Paste, Some(CONTEXT)),
        KeyBinding::new("secondary-c", Copy, Some(CONTEXT)),
        KeyBinding::new("secondary-x", Cut, Some(CONTEXT)),
    ]);
}

/// One laid-out line from the last paint, for hit-testing and IME bounds.
struct LaidLine {
    /// Byte offset of the line's first character in the content.
    start: usize,
    shaped: ShapedLine,
}

pub struct TextInput {
    focus_handle: FocusHandle,
    content: String,
    /// An i18n message id, resolved at render so it follows the UI language.
    placeholder: &'static str,
    multiline: bool,
    masked: bool,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_lines: Vec<LaidLine>,
    last_bounds: Option<Bounds<Pixels>>,
    is_selecting: bool,
}

impl TextInput {
    pub fn new(placeholder: &'static str, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle().tab_stop(true),
            content: String::new(),
            placeholder,
            multiline: false,
            masked: false,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_lines: Vec::new(),
            last_bounds: None,
            is_selecting: false,
        }
    }

    /// Enter inserts a newline instead of bubbling up.
    pub fn multiline(mut self) -> Self {
        self.multiline = true;
        self
    }

    /// Show a bullet per character (password fields).
    pub fn masked(mut self) -> Self {
        self.masked = true;
        self
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    pub fn set_text(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.content = text.into();
        if !self.multiline {
            self.content = self.content.replace('\n', " ");
        }
        let end = self.content.len();
        self.selected_range = end..end;
        self.selection_reversed = false;
        self.marked_range = None;
        cx.notify();
    }

    pub fn set_placeholder(&mut self, placeholder: &'static str, cx: &mut Context<Self>) {
        self.placeholder = placeholder;
        cx.notify();
    }

    // ---- actions ----------------------------------------------------------

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), cx);
        } else {
            self.move_to(self.selected_range.start, cx)
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), cx);
        } else {
            self.move_to(self.selected_range.end, cx)
        }
    }

    fn up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        let target = self.vertical_target(-1).unwrap_or(0);
        self.move_to(target, cx);
    }

    fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        let target = self.vertical_target(1).unwrap_or(self.content.len());
        self.move_to(target, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
        self.select_to(self.content.len(), cx)
    }

    /// Start of the current line.
    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        let line = self.line_span(self.cursor_offset());
        self.move_to(line.start, cx);
    }

    /// End of the current line.
    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        let line = self.line_span(self.cursor_offset());
        self.move_to(line.end, cx);
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        if self.multiline {
            self.replace_text_in_range(None, "\n", window, cx);
        } else {
            cx.propagate();
        }
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.previous_boundary(self.cursor_offset()), cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.next_boundary(self.cursor_offset()), cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let text = text.replace("\r\n", "\n");
            let text = if self.multiline {
                text
            } else {
                text.replace('\n', " ")
            };
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() && !self.masked {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() && !self.masked {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx)
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle);
        self.is_selecting = true;
        let index = self.index_for_mouse_position(event.position);
        if event.modifiers.shift {
            self.select_to(index, cx);
        } else {
            self.move_to(index, cx)
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), cx);
        }
    }

    // ---- offsets ----------------------------------------------------------

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        cx.notify()
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset
        } else {
            self.selected_range.end = offset
        };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        cx.notify()
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content[..offset]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content[offset..]
            .chars()
            .next()
            .map_or(self.content.len(), |c| offset + c.len_utf8())
    }

    /// The byte range of the line containing `offset` (newline excluded).
    fn line_span(&self, offset: usize) -> Range<usize> {
        let start = self.content[..offset].rfind('\n').map_or(0, |i| i + 1);
        let end = self.content[offset..]
            .find('\n')
            .map_or(self.content.len(), |i| offset + i);
        start..end
    }

    /// The offset one line up (`-1`) or down (`1`) at the same x, from the
    /// last layout; `None` past the first or last line.
    fn vertical_target(&self, direction: isize) -> Option<usize> {
        let cursor = self.cursor_offset();
        let current = self.laid_line_index(cursor)?;
        let target = current.checked_add_signed(direction)?;
        let from = &self.last_lines[current];
        let to = self.last_lines.get(target)?;
        let x = from
            .shaped
            .x_for_index(self.display_offset(from.start, cursor - from.start));
        let display = to.shaped.closest_index_for_x(x);
        Some(to.start + self.content_offset(to.start, display))
    }

    fn laid_line_index(&self, offset: usize) -> Option<usize> {
        self.last_lines
            .iter()
            .rposition(|line| line.start <= offset)
    }

    /// Map a byte offset within the line starting at `line_start` to the
    /// displayed text (identical unless masked).
    fn display_offset(&self, line_start: usize, offset_in_line: usize) -> usize {
        if self.masked {
            self.content[line_start..line_start + offset_in_line]
                .chars()
                .count()
                * MASK.len_utf8()
        } else {
            offset_in_line
        }
    }

    fn content_offset(&self, line_start: usize, display: usize) -> usize {
        if self.masked {
            let chars = display / MASK.len_utf8();
            self.content[line_start..]
                .char_indices()
                .nth(chars)
                .map_or(self.content.len() - line_start, |(i, _)| i)
        } else {
            display
        }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        let Some(bounds) = self.last_bounds else {
            return 0;
        };
        if self.last_lines.is_empty() || position.y < bounds.top() {
            return 0;
        }
        let line_height = bounds.size.height / self.last_lines.len() as f32;
        let row = ((position.y - bounds.top()) / line_height).floor() as usize;
        let Some(line) = self.last_lines.get(row) else {
            return self.content.len();
        };
        let display = line.shaped.closest_index_for_x(position.x - bounds.left());
        line.start + self.content_offset(line.start, display)
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        self.content[..offset].chars().map(char::len_utf16).sum()
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn sanitize<'a>(&self, text: &'a str) -> std::borrow::Cow<'a, str> {
        if self.multiline || !text.contains('\n') {
            text.into()
        } else {
            text.replace('\n', " ").into()
        }
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.marked_range = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        let new_text = self.sanitize(new_text).into_owned();

        self.content.replace_range(range.clone(), &new_text);
        let cursor = range.start + new_text.len();
        self.selected_range = cursor..cursor;
        self.selection_reversed = false;
        self.marked_range.take();
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        let new_text = self.sanitize(new_text).into_owned();

        self.content.replace_range(range.clone(), &new_text);
        self.marked_range =
            (!new_text.is_empty()).then(|| range.start..range.start + new_text.len());
        // The new selection is in UTF-16 units relative to the inserted text.
        self.selected_range = new_selected_range_utf16
            .as_ref()
            .map(|sel| {
                range.start + utf16_to_utf8(&new_text, sel.start)
                    ..range.start + utf16_to_utf8(&new_text, sel.end)
            })
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        let row = self.laid_line_index(range.start)?;
        let line = &self.last_lines[row];
        let span = self.line_span(line.start);
        let line_height = window.line_height();
        let top = bounds.top() + line_height * row as f32;
        let x = |offset: usize| {
            let offset = offset.clamp(span.start, span.end);
            line.shaped
                .x_for_index(self.display_offset(line.start, offset - line.start))
        };
        Some(Bounds::from_corners(
            point(bounds.left() + x(range.start), top),
            point(bounds.left() + x(range.end), top + line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let index = self.index_for_mouse_position(point);
        Some(self.offset_to_utf16(index))
    }
}

/// The UTF-8 length of the first `utf16_len` UTF-16 units of `text`.
fn utf16_to_utf8(text: &str, utf16_len: usize) -> usize {
    let mut units = 0;
    text.chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= utf16_len
        })
        .map(char::len_utf8)
        .sum()
}

/// The element that shapes, paints and hit-tests the field's lines.
struct TextElement {
    input: Entity<TextInput>,
    placeholder: SharedString,
    placeholder_color: Hsla,
    cursor_color: Hsla,
    selection_color: Hsla,
}

struct PrepaintState {
    lines: Vec<LaidLine>,
    cursor: Option<PaintQuad>,
    selections: Vec<PaintQuad>,
}

impl IntoElement for TextElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let line_count = self.input.read(cx).content.split('\n').count().max(1);
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = (window.line_height() * line_count as f32).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();

        if input.content.is_empty() {
            let placeholder = self.placeholder.clone();
            let run = TextRun {
                len: placeholder.len(),
                font: style.font(),
                color: self.placeholder_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let shaped = window
                .text_system()
                .shape_line(placeholder, font_size, &[run], None);
            let cursor = fill(
                Bounds::new(bounds.origin, size(px(2.), line_height)),
                self.cursor_color,
            );
            return PrepaintState {
                lines: vec![LaidLine { start: 0, shaped }],
                cursor: Some(cursor),
                selections: Vec::new(),
            };
        }

        let mut lines = Vec::new();
        let mut start = 0;
        for text in input.content.split('\n') {
            let display: SharedString = if input.masked {
                MASK.to_string().repeat(text.chars().count()).into()
            } else {
                text.to_string().into()
            };
            let base = TextRun {
                len: display.len(),
                font: style.font(),
                color: style.color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let runs = match input.marked_range.as_ref() {
                // Underline the IME composition when it sits on this line.
                Some(marked)
                    if !input.masked
                        && marked.start >= start
                        && marked.end <= start + text.len() =>
                {
                    let (a, b) = (marked.start - start, marked.end - start);
                    vec![
                        TextRun {
                            len: a,
                            ..base.clone()
                        },
                        TextRun {
                            len: b - a,
                            underline: Some(UnderlineStyle {
                                color: Some(base.color),
                                thickness: px(1.),
                                wavy: false,
                            }),
                            ..base.clone()
                        },
                        TextRun {
                            len: display.len() - b,
                            ..base
                        },
                    ]
                    .into_iter()
                    .filter(|run| run.len > 0)
                    .collect()
                }
                _ => vec![base],
            };
            let shaped = window
                .text_system()
                .shape_line(display, font_size, &runs, None);
            lines.push(LaidLine { start, shaped });
            start += text.len() + 1;
        }

        let x_of = |offset: usize, row: usize| {
            let line = &lines[row];
            line.shaped
                .x_for_index(input.display_offset(line.start, offset - line.start))
        };
        let row_of = |offset: usize| lines.iter().rposition(|l| l.start <= offset).unwrap_or(0);

        let selected = input.selected_range.clone();
        let mut selections = Vec::new();
        let mut cursor = None;
        if selected.is_empty() {
            let row = row_of(input.cursor_offset());
            let x = x_of(input.cursor_offset(), row);
            cursor = Some(fill(
                Bounds::new(
                    point(bounds.left() + x, bounds.top() + line_height * row as f32),
                    size(px(2.), line_height),
                ),
                self.cursor_color,
            ));
        } else {
            let (first, last) = (row_of(selected.start), row_of(selected.end));
            for (row, line) in lines.iter().enumerate().take(last + 1).skip(first) {
                let line_end = input.line_span(line.start).end;
                let from = selected.start.max(line.start);
                let to = selected.end.min(line_end);
                let top = bounds.top() + line_height * row as f32;
                let right = if row < last {
                    x_of(line_end, row) + px(6.)
                } else {
                    x_of(to, row)
                };
                selections.push(fill(
                    Bounds::from_corners(
                        point(bounds.left() + x_of(from, row), top),
                        point(bounds.left() + right, top + line_height),
                    ),
                    self.selection_color,
                ));
            }
        }

        PrepaintState {
            lines,
            cursor,
            selections,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        for selection in prepaint.selections.drain(..) {
            window.paint_quad(selection);
        }
        let line_height = window.line_height();
        for (row, line) in prepaint.lines.iter().enumerate() {
            let origin = point(bounds.left(), bounds.top() + line_height * row as f32);
            line.shaped.paint(origin, line_height, window, cx).ok();
        }
        if focus_handle.is_focused(window) {
            if let Some(cursor) = prepaint.cursor.take() {
                window.paint_quad(cursor);
            }
        }

        let lines = std::mem::take(&mut prepaint.lines);
        self.input.update(cx, |input, _| {
            // The placeholder's layout is not the content's.
            input.last_lines = if input.content.is_empty() {
                Vec::new()
            } else {
                lines
            };
            input.last_bounds = Some(bounds);
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::from_appearance(window.appearance());
        let focused = self.focus_handle.is_focused(window);
        div()
            .flex()
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .w_full()
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(if focused { theme.accent } else { theme.border })
            .bg(theme.input)
            .text_size(px(13.))
            .when(self.multiline, |this| {
                this.font_family("Consolas").min_h(px(120.))
            })
            .child(TextElement {
                input: cx.entity(),
                placeholder: if self.placeholder.is_empty() {
                    SharedString::default()
                } else {
                    cx.global::<I18n>().tr(self.placeholder).into()
                },
                placeholder_color: theme.muted_foreground.into(),
                cursor_color: theme.accent.into(),
                selection_color: theme.selection.into(),
            })
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
