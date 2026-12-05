//! The Result Grid (T5, ADR 0002): a hand-written gpui element that paints
//! only the rows and columns in view, so a Large Table scrolls the same at
//! row 10 and at row 10 million.
//!
//! The grid renders what core provides (ADR 0003): a capped
//! [`QueryResult`], sorted in memory on a header click, or a
//! [`WindowedTable`], whose windows are fetched on the tokio runtime as the
//! view reaches them and which re-sorts in the database. The vertical
//! scroll position is kept in rows, not pixels: 10M rows × 26px is beyond
//! what an `f32` pixel offset can address exactly.
//!
//! Rendering rules (M1 spec): NULL is a distinct muted token, never blank;
//! text is clipped at the cell edge; numbers are right-aligned; booleans
//! show as Postgres sends them (`t`/`f`); timestamps show as stored (UTC)
//! with local time in a tooltip. Double-click or Enter opens the Cell
//! Viewer.

use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    actions, div, fill, font, outline, point, prelude::*, px, size, App, BorderStyle, Bounds,
    ClipboardItem, ContentMask, Context, CursorStyle, DispatchPhase, Element, ElementId, Entity,
    EventEmitter, FocusHandle, Focusable, FontStyle, FontWeight, GlobalElementId, Hitbox,
    HitboxBehavior, Hsla, InspectorElementId, IntoElement, KeyBinding, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, ScrollWheelEvent,
    SharedString, Style, Task, TextRun, Window,
};
use gpui_tokio_bridge::Tokio;
use tafiql_core::{
    in_local_time, in_utc, QueryResult, Sort, SortDirection, ValueKind, WindowedTable,
};

use crate::i18n::I18n;
use crate::message::Message;
use crate::theme::Theme;

actions!(
    result_grid,
    [
        SelectUp,
        SelectDown,
        SelectLeft,
        SelectRight,
        SelectPageUp,
        SelectPageDown,
        CopyCell,
        OpenCell
    ]
);

const CONTEXT: &str = "ResultGrid";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", SelectUp, Some(CONTEXT)),
        KeyBinding::new("down", SelectDown, Some(CONTEXT)),
        KeyBinding::new("left", SelectLeft, Some(CONTEXT)),
        KeyBinding::new("right", SelectRight, Some(CONTEXT)),
        KeyBinding::new("pageup", SelectPageUp, Some(CONTEXT)),
        KeyBinding::new("pagedown", SelectPageDown, Some(CONTEXT)),
        KeyBinding::new("secondary-c", CopyCell, Some(CONTEXT)),
        KeyBinding::new("enter", OpenCell, Some(CONTEXT)),
    ]);
}

/// Compact table row (design guides, "Density tiers": tables ~26px).
const ROW_HEIGHT: f32 = 26.;
const HEADER_HEIGHT: f32 = 30.;
const TEXT_SIZE: f32 = 12.;
const TYPE_TEXT_SIZE: f32 = 11.;
const LINE_HEIGHT: f32 = 16.;
const FONT_FAMILY: &str = "Consolas";
/// Advance of one monospace character at [`TEXT_SIZE`].
const CHAR_WIDTH: f32 = 7.2;
/// Inset on each side of a cell's text.
const CELL_INSET: f32 = 12.;
const MIN_COLUMN_WIDTH: f32 = 64.;
/// Columns can be dragged narrower than they are sized.
const MIN_RESIZED_WIDTH: f32 = 36.;
const MAX_COLUMN_WIDTH: f32 = 360.;
/// How close to a header's right edge the resize grip reaches.
const RESIZE_GRIP: f32 = 4.;
/// Rows sampled to size columns: representative, and cheap.
const SAMPLE_ROWS: u64 = 200;
/// A cell never shapes more text than fits in the widest column.
const MAX_CELL_CHARS: usize = 400;
const NULL_LABEL: &str = "NULL";
const TOOLTIP_DELAY: Duration = Duration::from_millis(450);
/// Scrollbar track thickness and the thumb's inset within it.
const SCROLLBAR: f32 = 10.;
const THUMB_INSET: f32 = 2.;
const MIN_THUMB: f32 = 24.;

/// A row's cells are still on their way: shown in the first visible
/// column, so a loading row never passes for one of empty strings.
const LOADING_LABEL: &str = "…";

struct GridColumn {
    name: SharedString,
    type_name: SharedString,
    kind: ValueKind,
    width: f32,
}

/// What the grid shows.
enum Source {
    /// At most the row cap of rows, all in memory; `order` maps display
    /// rows to result rows while a sort is applied.
    Capped {
        result: Arc<QueryResult>,
        order: Option<Vec<usize>>,
    },
    /// Rows fetched a window at a time; one fetch runs at once.
    Windowed {
        table: WindowedTable,
        fetching: Option<Task<()>>,
        error: Option<String>,
    },
}

/// One cell as the grid knows it.
enum CellState<'a> {
    Value(Option<&'a str>),
    /// Its window has not arrived yet.
    Loading,
}

impl Source {
    fn len(&self) -> u64 {
        match self {
            Source::Capped { result, .. } => result.rows.len() as u64,
            Source::Windowed { table, .. } => table.scroll_len(),
        }
    }

    fn cell(&self, row: u64, col: usize) -> CellState<'_> {
        match self {
            Source::Capped { result, order } => {
                let row = row as usize;
                let row = order.as_ref().map_or(Some(row), |o| o.get(row).copied());
                CellState::Value(row.and_then(|row| result.rows.get(row, col)))
            }
            Source::Windowed { table, .. } => match table.row(row) {
                Some(view) => CellState::Value(view.get(col)),
                None => CellState::Loading,
            },
        }
    }
}

/// One value, for the Cell Viewer.
#[derive(Clone)]
pub struct CellContent {
    pub column: SharedString,
    pub type_name: SharedString,
    pub kind: ValueKind,
    /// 1-based, as the gutter shows it.
    pub row: u64,
    pub value: Option<String>,
}

/// The grid asks for a value to be opened in the Cell Viewer.
pub struct OpenCellEvent(pub CellContent);

impl EventEmitter<OpenCellEvent> for ResultGrid {}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Axis {
    Horizontal,
    Vertical,
}

/// What one scrollbar shows. Vertical units are rows, horizontal pixels.
#[derive(Clone, Copy)]
struct Thumb {
    start: f32,
    len: f32,
    /// Content units scrolled per track pixel dragged.
    scale: f64,
    scrolled: f64,
}

impl Thumb {
    /// `None` when everything fits.
    fn compute(track: f32, viewport: f64, max_scroll: f64, scrolled: f64) -> Option<Self> {
        if track <= 0. || viewport <= 0. || max_scroll <= 0. {
            return None;
        }
        let len = ((viewport / (viewport + max_scroll)) as f32 * track)
            .clamp(MIN_THUMB.min(track), track);
        let travel = (track - len).max(1.);
        Some(Self {
            start: (scrolled / max_scroll).clamp(0., 1.) as f32 * travel,
            len,
            scale: max_scroll / travel as f64,
            scrolled,
        })
    }
}

struct Drag {
    axis: Axis,
    pointer_start: f32,
    scrolled_start: f64,
    scale: f64,
}

struct Resize {
    col: usize,
    pointer_start: f32,
    width_start: f32,
}

/// Where a point within the element falls.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Hit {
    /// Near the right edge of a heading: drag to resize.
    HeaderEdge(usize),
    Header(usize),
    Cell(u64, usize),
    /// The row-number gutter or empty space.
    Nothing,
}

pub struct ResultGrid {
    source: Source,
    columns: Vec<GridColumn>,
    /// Column widths come from sampled values; windowed results are
    /// measured once their first window arrives.
    measured: bool,
    sort: Option<Sort>,
    /// The last sort a window arrived under; a sort that fails to load
    /// falls back to it.
    working_sort: Option<Sort>,
    /// Why the last sort could not be applied; the rows stay as they were.
    sort_failure: Option<String>,
    /// The selected cell as (display row, column).
    selected: Option<(u64, usize)>,
    /// The last "Copy all" succeeded and nothing changed since.
    copied: bool,
    /// The first visible row, fractional while scrolling.
    top: f64,
    /// How far the data columns are scrolled sideways, in pixels.
    h_offset: f32,
    /// The element's bounds in the last frame.
    bounds: Bounds<Pixels>,
    /// The pointer within the element, while it is over it.
    pointer: Option<Point<Pixels>>,
    tooltip_shown: bool,
    _tooltip_task: Option<Task<()>>,
    resizing: Option<Resize>,
    drag: Option<Drag>,
    focus_handle: FocusHandle,
}

impl ResultGrid {
    pub fn capped(result: Arc<QueryResult>, cx: &mut Context<Self>) -> Self {
        let columns = result
            .columns
            .iter()
            .enumerate()
            .map(|(col, name)| {
                let type_name = result.column_types.get(col).cloned().unwrap_or_default();
                column(name, &type_name)
            })
            .collect();
        let mut grid = Self::new(
            Source::Capped {
                result,
                order: None,
            },
            columns,
            None,
            cx,
        );
        grid.measure();
        grid
    }

    pub fn windowed(table: WindowedTable, cx: &mut Context<Self>) -> Self {
        let columns = table
            .info()
            .columns
            .iter()
            .map(|c| column(&c.name, &c.type_name))
            .collect();
        let sort = table.sort();
        Self::new(
            Source::Windowed {
                table,
                fetching: None,
                error: None,
            },
            columns,
            sort,
            cx,
        )
    }

    fn new(
        source: Source,
        columns: Vec<GridColumn>,
        sort: Option<Sort>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            source,
            columns,
            measured: false,
            sort,
            working_sort: sort,
            sort_failure: None,
            selected: None,
            copied: false,
            top: 0.,
            h_offset: 0.,
            bounds: Bounds::default(),
            pointer: None,
            tooltip_shown: false,
            _tooltip_task: None,
            resizing: None,
            drag: None,
            focus_handle: cx.focus_handle().tab_stop(true),
        }
    }

    /// A capped result cut off at the row cap.
    pub fn truncated(&self) -> bool {
        matches!(&self.source, Source::Capped { result, .. } if result.truncated)
    }

    /// Why the last window could not be fetched, or the last sort applied.
    pub fn error(&self) -> Option<&str> {
        match &self.source {
            Source::Windowed { error, .. } => error.as_deref().or(self.sort_failure.as_deref()),
            Source::Capped { .. } => None,
        }
    }

    /// A windowed result's exact length once known, and its Row Estimate;
    /// `None` for a capped result.
    pub fn windowed_len(&self) -> Option<(Option<u64>, Option<u64>)> {
        match &self.source {
            Source::Windowed { table, .. } => Some((table.known_len(), table.row_estimate())),
            Source::Capped { .. } => None,
        }
    }

    /// Size every column to its heading and its sampled values.
    fn measure(&mut self) {
        let sample = 0..self.source.len().min(SAMPLE_ROWS);
        if sample.is_empty() && matches!(self.source, Source::Windowed { .. }) {
            return;
        }
        for (col, column) in self.columns.iter_mut().enumerate() {
            let widest_value = sample
                .clone()
                .filter_map(|row| match self.source.cell(row, col) {
                    CellState::Value(None) => Some(NULL_LABEL.len()),
                    CellState::Value(Some(text)) => Some(text.chars().count()),
                    CellState::Loading => None,
                })
                .max()
                .unwrap_or(0);
            // Name, space, type, space, sort arrow.
            let heading = column.name.chars().count() + column.type_name.chars().count() + 3;
            column.width =
                chars_to_width(widest_value.max(heading)).clamp(MIN_COLUMN_WIDTH, MAX_COLUMN_WIDTH);
        }
        self.measured = true;
    }

    // ---- geometry ----------------------------------------------------------

    fn gutter(&self) -> f32 {
        chars_to_width(self.source.len().max(1).to_string().len())
    }

    fn data_width(&self) -> f32 {
        self.columns.iter().map(|c| c.width).sum()
    }

    fn column_span(&self, col: usize) -> (f32, f32) {
        let start: f32 = self.columns[..col].iter().map(|c| c.width).sum();
        (start, start + self.columns[col].width)
    }

    fn body_height(&self) -> f32 {
        (f32::from(self.bounds.size.height) - HEADER_HEIGHT).max(0.)
    }

    fn data_viewport(&self) -> f32 {
        (f32::from(self.bounds.size.width) - self.gutter()).max(0.)
    }

    /// Rows that fit in the body, fractional.
    fn visible_rows(&self) -> f64 {
        self.body_height() as f64 / ROW_HEIGHT as f64
    }

    fn max_top(&self) -> f64 {
        (self.source.len() as f64 - self.visible_rows()).max(0.)
    }

    fn max_h_offset(&self) -> f32 {
        (self.data_width() - self.data_viewport()).max(0.)
    }

    fn clamp_scroll(&mut self) {
        self.top = self.top.clamp(0., self.max_top());
        self.h_offset = self.h_offset.clamp(0., self.max_h_offset());
    }

    /// The display rows in view, partly visible ones included.
    fn visible_range(&self) -> Range<u64> {
        let first = self.top.floor() as u64;
        let last = (self.top + self.visible_rows()).ceil() as u64 + 1;
        first..last.min(self.source.len())
    }

    /// The rows worth having loaded: the view, a screen either side.
    fn wanted_range(&self) -> Range<u64> {
        let view = self.visible_range();
        let screen = (view.end - view.start).max(1);
        view.start.saturating_sub(screen)..view.end + screen
    }

    fn hit(&self, at: Point<Pixels>) -> Hit {
        let (x, y) = (f32::from(at.x), f32::from(at.y));
        let gutter = self.gutter();
        if x < gutter {
            return Hit::Nothing;
        }
        let data_x = x - gutter + self.h_offset;
        let mut start = 0.;
        let mut column = None;
        for (col, c) in self.columns.iter().enumerate() {
            let end = start + c.width;
            if y < HEADER_HEIGHT && (data_x - end).abs() <= RESIZE_GRIP {
                return Hit::HeaderEdge(col);
            }
            if data_x >= start && data_x < end {
                column = Some(col);
            }
            start = end;
        }
        let Some(col) = column else {
            return Hit::Nothing;
        };
        if y < HEADER_HEIGHT {
            return Hit::Header(col);
        }
        let row = (self.top + ((y - HEADER_HEIGHT) / ROW_HEIGHT) as f64).floor() as u64;
        if row < self.source.len() {
            Hit::Cell(row, col)
        } else {
            Hit::Nothing
        }
    }

    // ---- loading -----------------------------------------------------------

    /// Fetch the next missing window around the view, if none is under way.
    /// Each arrival re-renders, which asks for the next.
    fn ensure_loaded(&mut self, cx: &mut Context<Self>) {
        let wanted = self.wanted_range();
        let Source::Windowed {
            table,
            fetching,
            error,
        } = &mut self.source
        else {
            return;
        };
        if fetching.is_some() || error.is_some() {
            return;
        }
        let Some(request) = table.next_request(wanted) else {
            return;
        };
        let fetch = Tokio::spawn(cx, request.fetch());
        *fetching = Some(cx.spawn(async move |this, cx| {
            let fetched = fetch.await;
            this.update(cx, |this, cx| {
                let failure = match fetched {
                    Ok(Ok(window)) => {
                        if let Source::Windowed { table, .. } = &mut this.source {
                            table.insert(window);
                        }
                        this.working_sort = this.sort;
                        None
                    }
                    Ok(Err(e)) => Some(e.to_string()),
                    Err(e) => Some(e.to_string()),
                };
                if let Source::Windowed {
                    table,
                    fetching,
                    error,
                } = &mut this.source
                {
                    *fetching = None;
                    if let Some(failure) = failure {
                        if this.sort != this.working_sort {
                            // The new sort can't be served: go back to the
                            // last one that could, and say why.
                            this.sort = this.working_sort;
                            table.set_sort(this.sort);
                            this.sort_failure = Some(failure);
                        } else {
                            *error = Some(failure);
                        }
                    }
                }
                if !this.measured {
                    this.measure();
                }
                this.clamp_scroll();
                cx.notify();
            })
            .ok();
        }));
    }

    // ---- sorting -----------------------------------------------------------

    /// A header click: ascending, then descending, then back to unsorted.
    fn cycle_sort(&mut self, col: usize, cx: &mut Context<Self>) {
        let next = Sort::after_click(self.sort, col);
        self.sort = next;
        self.sort_failure = None;
        match &mut self.source {
            Source::Capped { result, order } => {
                *order = next.map(|sort| result.sorted_order(sort));
            }
            Source::Windowed {
                table,
                fetching,
                error,
            } => {
                table.set_sort(next);
                *fetching = None;
                *error = None;
            }
        }
        self.top = 0.;
        self.selected = None;
        self.copied = false;
        cx.notify();
    }

    // ---- selection ---------------------------------------------------------

    fn select(&mut self, row: u64, col: usize, cx: &mut Context<Self>) {
        self.selected = Some((row, col));
        self.copied = false;
        cx.notify();
    }

    /// Move the selection; the first press selects the first cell. The view
    /// follows it on both axes.
    fn move_selection(&mut self, rows: i64, cols: isize, cx: &mut Context<Self>) {
        let len = self.source.len();
        if len == 0 || self.columns.is_empty() {
            return;
        }
        let (row, col) = match self.selected {
            None => (0, 0),
            Some((row, col)) => (
                row.saturating_add_signed(rows).min(len - 1),
                col.saturating_add_signed(cols).min(self.columns.len() - 1),
            ),
        };
        let visible = self.visible_rows().floor().max(1.);
        if (row as f64) < self.top {
            self.top = row as f64;
        } else if row as f64 + 1. > self.top + visible {
            self.top = row as f64 + 1. - visible;
        }
        let (start, end) = self.column_span(col);
        let viewport = self.data_viewport();
        if start < self.h_offset {
            self.h_offset = start;
        } else if viewport > 0. && end > self.h_offset + viewport {
            self.h_offset = end - viewport;
        }
        self.clamp_scroll();
        self.select(row, col, cx);
    }

    fn page(&self) -> i64 {
        (self.visible_rows().floor() as i64 - 1).max(1)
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

    fn select_page_up(&mut self, _: &SelectPageUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(-self.page(), 0, cx);
    }

    fn select_page_down(&mut self, _: &SelectPageDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(self.page(), 0, cx);
    }

    /// Copy the selected cell's value; NULL copies as an empty string.
    fn copy_cell(&mut self, _: &CopyCell, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((row, col)) = self.selected {
            if let CellState::Value(value) = self.source.cell(row, col) {
                let text = value.unwrap_or_default().to_string();
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
    }

    fn open_selected(&mut self, _: &OpenCell, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((row, col)) = self.selected {
            self.open_cell(row, col, cx);
        }
    }

    fn open_cell(&mut self, row: u64, col: usize, cx: &mut Context<Self>) {
        let CellState::Value(value) = self.source.cell(row, col) else {
            return;
        };
        let column = &self.columns[col];
        let content = CellContent {
            column: column.name.clone(),
            type_name: column.type_name.clone(),
            kind: column.kind,
            row: row + 1,
            value: value.map(str::to_string),
        };
        cx.emit(OpenCellEvent(content));
    }

    /// Whether every row is in memory, so "Copy all" can copy them.
    pub fn can_copy_all(&self) -> bool {
        matches!(self.source, Source::Capped { .. })
    }

    /// The last "Copy all" succeeded and the selection hasn't moved since.
    pub fn copied(&self) -> bool {
        self.copied
    }

    /// Copy every row shown, in display order, with headers, as
    /// tab-separated text that pastes into a spreadsheet.
    pub fn copy_all(&mut self, cx: &mut Context<Self>) {
        if !self.can_copy_all() {
            return;
        }
        let names: Vec<&str> = self.columns.iter().map(|c| c.name.as_ref()).collect();
        let mut text = names.join("\t");
        for row in 0..self.source.len() {
            text.push('\n');
            let cells: Vec<&str> = (0..self.columns.len())
                .map(|col| match self.source.cell(row, col) {
                    CellState::Value(value) => value.unwrap_or(""),
                    CellState::Loading => "",
                })
                .collect();
            text.push_str(&cells.join("\t"));
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = true;
        cx.notify();
    }

    // ---- pointer -----------------------------------------------------------

    fn scroll_by(&mut self, delta: Point<Pixels>, cx: &mut Context<Self>) {
        self.top -= f32::from(delta.y) as f64 / ROW_HEIGHT as f64;
        self.h_offset -= f32::from(delta.x);
        self.clamp_scroll();
        cx.notify();
    }

    fn mouse_down(&mut self, at: Point<Pixels>, clicks: usize, cx: &mut Context<Self>) {
        match self.hit(at) {
            Hit::HeaderEdge(col) => {
                self.resizing = Some(Resize {
                    col,
                    pointer_start: f32::from(at.x),
                    width_start: self.columns[col].width,
                });
            }
            Hit::Header(col) => self.cycle_sort(col, cx),
            Hit::Cell(row, col) => {
                self.select(row, col, cx);
                if clicks == 2 {
                    self.open_cell(row, col, cx);
                }
            }
            Hit::Nothing => {}
        }
    }

    fn mouse_move(&mut self, at: Point<Pixels>, over: bool, cx: &mut Context<Self>) {
        if let Some(resize) = &self.resizing {
            let width = resize.width_start + f32::from(at.x) - resize.pointer_start;
            self.columns[resize.col].width = width.max(MIN_RESIZED_WIDTH);
            self.clamp_scroll();
            cx.notify();
            return;
        }
        let before = self.pointer.map(|p| self.hit(p));
        self.pointer = over.then_some(at);
        let now = self.pointer.map(|p| self.hit(p));
        if before != now {
            self.tooltip_shown = false;
            self._tooltip_task = None;
            if self.local_time_at_pointer().is_some() {
                self._tooltip_task = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(TOOLTIP_DELAY).await;
                    this.update(cx, |this, cx| {
                        this.tooltip_shown = true;
                        cx.notify();
                    })
                    .ok();
                }));
            }
            cx.notify();
        }
    }

    fn mouse_up(&mut self, cx: &mut Context<Self>) {
        if self.resizing.take().is_some() {
            cx.notify();
        }
    }

    /// Local time for the timestamptz value under the pointer.
    fn local_time_at_pointer(&self) -> Option<String> {
        let Hit::Cell(row, col) = self.hit(self.pointer?) else {
            return None;
        };
        if self.columns[col].kind != ValueKind::Timestamptz {
            return None;
        }
        match self.source.cell(row, col) {
            CellState::Value(Some(text)) => in_local_time(text),
            _ => None,
        }
    }

    // ---- scrollbars --------------------------------------------------------

    fn thumb(&self, axis: Axis) -> Option<Thumb> {
        match axis {
            Axis::Vertical => Thumb::compute(
                self.body_height(),
                self.visible_rows(),
                self.max_top(),
                self.top,
            ),
            Axis::Horizontal => Thumb::compute(
                self.data_viewport(),
                self.data_viewport() as f64,
                self.max_h_offset() as f64,
                self.h_offset as f64,
            ),
        }
    }

    fn scroll_to(&mut self, axis: Axis, scrolled: f64) {
        match axis {
            Axis::Vertical => self.top = scrolled,
            Axis::Horizontal => self.h_offset = scrolled as f32,
        }
        self.clamp_scroll();
    }

    /// Where a track starts in window coordinates: tracks span exactly the
    /// body (vertical) or the data columns (horizontal).
    fn track_origin(&self, axis: Axis) -> f32 {
        match axis {
            Axis::Vertical => f32::from(self.bounds.origin.y) + HEADER_HEIGHT,
            Axis::Horizontal => f32::from(self.bounds.origin.x) + self.gutter(),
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
            self.scroll_to(axis, (along_track - thumb.len / 2.) as f64 * thumb.scale);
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
        let (axis, scrolled) = (
            drag.axis,
            drag.scrolled_start + (pointer - drag.pointer_start) as f64 * drag.scale,
        );
        self.scroll_to(axis, scrolled);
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
            .bg(theme.table_header)
            .map(|this| {
                if horizontal {
                    this.h(px(SCROLLBAR)).flex_1().border_t_1()
                } else {
                    this.w(px(SCROLLBAR)).flex_1().border_l_1()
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
                    let pointer = if horizontal {
                        event.position.x
                    } else {
                        event.position.y
                    };
                    let along = f32::from(pointer) - this.track_origin(axis);
                    this.jump_to(axis, along, cx);
                }),
            )
            .child(thumb_el)
    }

    // ---- painting ----------------------------------------------------------

    /// Everything one frame paints, read from the grid before any painting
    /// starts (painting text needs the app mutably).
    fn frame(&self, bounds: Bounds<Pixels>, theme: &Theme, focused: bool) -> Frame {
        let origin = bounds.origin;
        let at = |x: f32, y: f32| point(origin.x + px(x), origin.y + px(y));
        let rect = |x: f32, y: f32, w: f32, h: f32| Bounds::new(at(x, y), size(px(w), px(h)));
        let width = f32::from(bounds.size.width);
        let height = f32::from(bounds.size.height);
        let gutter = self.gutter();
        let rows = self.visible_range();
        let row_y = |row: u64| HEADER_HEIGHT + ((row as f64 - self.top) * ROW_HEIGHT as f64) as f32;
        let hover = self.pointer.map(|p| self.hit(p));
        let hovered_row = match hover {
            Some(Hit::Cell(row, _)) => Some(row),
            _ => None,
        };
        let text_color: Hsla = theme.foreground.into();
        let muted: Hsla = theme.muted_foreground.into();

        // Visible columns with their x within the element.
        let mut columns = Vec::new();
        let mut start = gutter - self.h_offset;
        for (col, column) in self.columns.iter().enumerate() {
            let end = start + column.width;
            if end > gutter && start < width {
                columns.push((col, start, column));
            }
            start = end;
        }
        let data_end = start.min(width);

        let mut body = Vec::new();
        for row in rows.clone() {
            let y = row_y(row);
            let selected_row = self.selected.is_some_and(|(r, _)| r == row);
            if selected_row {
                body.push(Prim::Quad(fill(
                    rect(gutter, y, width - gutter, ROW_HEIGHT),
                    theme.selection,
                )));
            } else if hovered_row == Some(row) {
                body.push(Prim::Quad(fill(
                    rect(gutter, y, width - gutter, ROW_HEIGHT),
                    theme.row_hover,
                )));
            }
            for (nth, &(col, x, column)) in columns.iter().enumerate() {
                let cell = rect(x, y, column.width, ROW_HEIGHT);
                let right_aligned = column.kind == ValueKind::Number;
                let text = match self.source.cell(row, col) {
                    CellState::Loading if nth == 0 => Some(Text {
                        text: LOADING_LABEL.into(),
                        color: muted,
                        ..Text::new(cell, false)
                    }),
                    CellState::Loading => None,
                    CellState::Value(None) => Some(Text {
                        text: NULL_LABEL.into(),
                        color: muted,
                        italic: true,
                        ..Text::new(cell, right_aligned)
                    }),
                    CellState::Value(Some(value)) => Some(Text {
                        text: match column.kind {
                            // As stored: UTC, whatever the session's zone.
                            ValueKind::Timestamptz => {
                                in_utc(value).map_or_else(|| cell_line(value), SharedString::from)
                            }
                            _ => cell_line(value),
                        },
                        color: text_color,
                        ..Text::new(cell, right_aligned)
                    }),
                };
                body.extend(text.map(Prim::Text));
            }
            body.push(Prim::Quad(fill(
                rect(gutter, y + ROW_HEIGHT - 1., data_end - gutter, 1.),
                theme.grid_line,
            )));
        }
        let body_bottom = rows
            .end
            .checked_sub(1)
            .map_or(HEADER_HEIGHT, |r| row_y(r) + ROW_HEIGHT);
        for &(_, x, column) in &columns {
            let right = x + column.width - 1.;
            body.push(Prim::Quad(fill(
                rect(right, HEADER_HEIGHT, 1., body_bottom - HEADER_HEIGHT),
                theme.grid_line,
            )));
        }
        if let Some((row, col)) = self.selected {
            if let Some(&(_, x, column)) = columns.iter().find(|(c, _, _)| *c == col) {
                if rows.contains(&row) {
                    let border = if focused { theme.accent } else { theme.border };
                    body.push(Prim::Quad(outline(
                        rect(x, row_y(row), column.width, ROW_HEIGHT),
                        border,
                        BorderStyle::Solid,
                    )));
                }
            }
        }

        let mut gutter_prims = vec![Prim::Quad(fill(
            rect(0., HEADER_HEIGHT, gutter, height - HEADER_HEIGHT),
            theme.table_header,
        ))];
        for row in rows.clone() {
            let y = row_y(row);
            let selected_row = self.selected.is_some_and(|(r, _)| r == row);
            gutter_prims.push(Prim::Text(Text {
                text: (row + 1).to_string().into(),
                color: if selected_row {
                    theme.accent.into()
                } else {
                    muted
                },
                ..Text::new(rect(0., y, gutter, ROW_HEIGHT), true)
            }));
            gutter_prims.push(Prim::Quad(fill(
                rect(0., y + ROW_HEIGHT - 1., gutter, 1.),
                theme.grid_line,
            )));
        }
        gutter_prims.push(Prim::Quad(fill(
            rect(gutter - 1., 0., 1., height),
            theme.grid_line,
        )));

        let mut header = vec![Prim::Quad(fill(
            rect(0., 0., width, HEADER_HEIGHT),
            theme.table_header,
        ))];
        let resize_col = match (&self.resizing, hover) {
            (Some(r), _) => Some(r.col),
            (None, Some(Hit::HeaderEdge(col))) => Some(col),
            _ => None,
        };
        for &(col, x, column) in &columns {
            let cell = rect(x, 0., column.width, HEADER_HEIGHT);
            let arrow = match self.sort {
                Some(s) if s.column == col => match s.direction {
                    SortDirection::Ascending => " ▲",
                    SortDirection::Descending => " ▼",
                },
                _ => "",
            };
            header.push(Prim::Heading(Heading {
                bounds: cell,
                name: column.name.clone(),
                type_name: column.type_name.clone(),
                arrow,
                right_aligned: column.kind == ValueKind::Number,
                color: text_color,
                muted,
                accent: theme.accent.into(),
            }));
            let edge_color = if resize_col == Some(col) {
                theme.accent
            } else {
                theme.grid_line
            };
            let edge_width = if resize_col == Some(col) { 2. } else { 1. };
            header.push(Prim::Quad(fill(
                rect(x + column.width - edge_width, 0., edge_width, HEADER_HEIGHT),
                edge_color,
            )));
        }
        header.push(Prim::Quad(fill(
            rect(0., HEADER_HEIGHT - 1., width, 1.),
            theme.border,
        )));

        Frame {
            background: fill(bounds, theme.background),
            body_clip: rect(
                gutter,
                HEADER_HEIGHT,
                (width - gutter).max(0.),
                (height - HEADER_HEIGHT).max(0.),
            ),
            body,
            gutter_clip: rect(0., HEADER_HEIGHT, gutter, (height - HEADER_HEIGHT).max(0.)),
            gutter: gutter_prims,
            header_clip: rect(0., 0., width, HEADER_HEIGHT),
            header,
            resize_cursor: resize_col.is_some(),
        }
    }
}

fn column(name: &str, type_name: &str) -> GridColumn {
    GridColumn {
        name: name.to_string().into(),
        type_name: type_name.to_string().into(),
        kind: ValueKind::of(type_name),
        width: MIN_COLUMN_WIDTH,
    }
}

fn chars_to_width(chars: usize) -> f32 {
    chars as f32 * CHAR_WIDTH + 2. * CELL_INSET
}

/// A value as one line of cell text: no line breaks, and no more than can
/// show.
fn cell_line(value: &str) -> SharedString {
    let clipped = match value.char_indices().nth(MAX_CELL_CHARS) {
        Some((end, _)) => &value[..end],
        None => value,
    };
    if clipped.contains(['\n', '\r', '\t']) {
        clipped.replace(['\n', '\r', '\t'], " ").into()
    } else {
        clipped.to_string().into()
    }
}

/// One frame of the grid, three clipped layers.
struct Frame {
    background: PaintQuad,
    body_clip: Bounds<Pixels>,
    body: Vec<Prim>,
    gutter_clip: Bounds<Pixels>,
    gutter: Vec<Prim>,
    header_clip: Bounds<Pixels>,
    header: Vec<Prim>,
    resize_cursor: bool,
}

enum Prim {
    Quad(PaintQuad),
    Text(Text),
    Heading(Heading),
}

/// Text in a cell, clipped to it.
struct Text {
    cell: Bounds<Pixels>,
    text: SharedString,
    color: Hsla,
    italic: bool,
    right_aligned: bool,
}

impl Text {
    fn new(cell: Bounds<Pixels>, right_aligned: bool) -> Self {
        Self {
            cell,
            text: SharedString::default(),
            color: Hsla::default(),
            italic: false,
            right_aligned,
        }
    }
}

/// A column heading: name, its type, and the sort arrow.
struct Heading {
    bounds: Bounds<Pixels>,
    name: SharedString,
    type_name: SharedString,
    arrow: &'static str,
    right_aligned: bool,
    color: Hsla,
    muted: Hsla,
    accent: Hsla,
}

fn run(len: usize, color: Hsla, weight: FontWeight, italic: bool) -> TextRun {
    let mut font = font(FONT_FAMILY);
    font.weight = weight;
    if italic {
        font.style = FontStyle::Italic;
    }
    TextRun {
        len,
        font,
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

fn paint_prims(prims: Vec<Prim>, clip: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
        for prim in prims {
            match prim {
                Prim::Quad(quad) => window.paint_quad(quad),
                Prim::Text(text) => paint_text(text, window, cx),
                Prim::Heading(heading) => paint_heading(heading, window, cx),
            }
        }
    });
}

fn paint_text(text: Text, window: &mut Window, cx: &mut App) {
    if text.text.is_empty() {
        return;
    }
    let runs = [run(
        text.text.len(),
        text.color,
        FontWeight::NORMAL,
        text.italic,
    )];
    let line = window
        .text_system()
        .shape_line(text.text, px(TEXT_SIZE), &runs, None);
    let cell = text.cell;
    let x = if text.right_aligned {
        cell.right() - px(CELL_INSET) - line.width
    } else {
        cell.left() + px(CELL_INSET)
    };
    let y = cell.top() + (cell.size.height - px(LINE_HEIGHT)) / 2.;
    // Clip at the cell's inner edge, so text never touches the grid line.
    let inner = Bounds::new(
        point(cell.left() + px(CELL_INSET / 2.), cell.top()),
        size(cell.size.width - px(CELL_INSET), cell.size.height),
    );
    window.with_content_mask(Some(ContentMask { bounds: inner }), |window| {
        line.paint(point(x, y), px(LINE_HEIGHT), window, cx).ok();
    });
}

fn paint_heading(heading: Heading, window: &mut Window, cx: &mut App) {
    let shape = |text: SharedString, size: f32, color, weight, window: &mut Window| {
        let runs = [run(text.len(), color, weight, false)];
        window.text_system().shape_line(text, px(size), &runs, None)
    };
    let name = shape(
        heading.name,
        TEXT_SIZE,
        heading.color,
        FontWeight::MEDIUM,
        window,
    );
    let type_name = shape(
        heading.type_name,
        TYPE_TEXT_SIZE,
        heading.muted,
        FontWeight::NORMAL,
        window,
    );
    let arrow = shape(
        heading.arrow.into(),
        TYPE_TEXT_SIZE,
        heading.accent,
        FontWeight::NORMAL,
        window,
    );
    let gap = px(6.);
    let total = name.width + gap + type_name.width + arrow.width;
    let cell = heading.bounds;
    let mut x = if heading.right_aligned {
        (cell.right() - px(CELL_INSET) - total).max(cell.left() + px(CELL_INSET))
    } else {
        cell.left() + px(CELL_INSET)
    };
    let y = cell.top() + (cell.size.height - px(LINE_HEIGHT)) / 2.;
    // The sort arrow always shows: a narrow column clips the name and
    // type before it, never the arrow.
    let arrow_right = cell.right() - px(CELL_INSET / 2.);
    let inner = Bounds::new(
        point(cell.left() + px(CELL_INSET / 2.), cell.top()),
        size(
            (arrow_right - arrow.width - cell.left() - px(CELL_INSET / 2.)).max(px(0.)),
            cell.size.height,
        ),
    );
    window.with_content_mask(Some(ContentMask { bounds: inner }), |window| {
        name.paint(point(x, y), px(LINE_HEIGHT), window, cx).ok();
        x += name.width + gap;
        type_name
            .paint(point(x, y), px(LINE_HEIGHT), window, cx)
            .ok();
        x += type_name.width;
    });
    let arrow_x = x.min(arrow_right - arrow.width);
    arrow
        .paint(point(arrow_x, y), px(LINE_HEIGHT), window, cx)
        .ok();
}

/// The grid's painted surface: header, pinned row-number gutter and the
/// visible cells.
struct GridElement {
    grid: Entity<ResultGrid>,
    theme: Theme,
}

impl IntoElement for GridElement {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for GridElement {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = gpui::relative(1.).into();
        style.size.height = gpui::relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        let resized = self.grid.update(cx, |grid, _| {
            let resized = grid.bounds.size != bounds.size;
            grid.bounds = bounds;
            if resized {
                grid.clamp_scroll();
            }
            resized
        });
        if resized {
            // What is loaded and how the scrollbars sit depend on the size.
            self.grid.update(cx, |_, cx| cx.notify());
        }
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        let grid = self.grid.read(cx);
        let focused = grid.focus_handle.is_focused(window);
        let focus = grid.focus_handle.clone();
        let frame = grid.frame(bounds, &self.theme, focused);
        if frame.resize_cursor {
            window.set_cursor_style(CursorStyle::ResizeLeftRight, hitbox);
        }
        window.paint_quad(frame.background);
        paint_prims(frame.body, frame.body_clip, window, cx);
        paint_prims(frame.gutter, frame.gutter_clip, window, cx);
        paint_prims(frame.header, frame.header_clip, window, cx);

        let origin = bounds.origin;
        let local = move |p: Point<Pixels>| point(p.x - origin.x, p.y - origin.y);
        window.on_mouse_event({
            let (grid, hitbox) = (self.grid.clone(), hitbox.clone());
            move |event: &ScrollWheelEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && hitbox.is_hovered(window) {
                    let delta = event.delta.pixel_delta(px(ROW_HEIGHT));
                    grid.update(cx, |grid, cx| grid.scroll_by(delta, cx));
                    cx.stop_propagation();
                }
            }
        });
        window.on_mouse_event({
            let (grid, hitbox) = (self.grid.clone(), hitbox.clone());
            move |event: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble
                    && event.button == MouseButton::Left
                    && hitbox.is_hovered(window)
                {
                    window.focus(&focus);
                    let at = local(event.position);
                    grid.update(cx, |grid, cx| grid.mouse_down(at, event.click_count, cx));
                }
            }
        });
        window.on_mouse_event({
            let (grid, hitbox) = (self.grid.clone(), hitbox.clone());
            move |event: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble {
                    let over = hitbox.is_hovered(window);
                    let at = local(event.position);
                    grid.update(cx, |grid, cx| grid.mouse_move(at, over, cx));
                }
            }
        });
        window.on_mouse_event({
            let grid = self.grid.clone();
            move |event: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                    grid.update(cx, |grid, cx| grid.mouse_up(cx));
                }
            }
        });
    }
}

impl Focusable for ResultGrid {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ResultGrid {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::from_appearance(window.appearance());
        let i18n = cx.global::<I18n>().clone();
        self.clamp_scroll();
        self.ensure_loaded(cx);

        let tooltip = self
            .tooltip_shown
            .then(|| self.local_time_at_pointer().zip(self.pointer))
            .flatten()
            .map(|(time, at)| {
                div()
                    .absolute()
                    .left(at.x + px(12.))
                    .top(at.y + px(18.))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(theme.panel)
                    .border_1()
                    .border_color(theme.border)
                    .text_size(px(11.))
                    .text_color(theme.foreground)
                    .whitespace_nowrap()
                    .child(
                        Message::new("grid-local-time")
                            .arg("time", time)
                            .render(&i18n),
                    )
            });

        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_page_up))
            .on_action(cx.listener(Self::select_page_down))
            .on_action(cx.listener(Self::copy_cell))
            .on_action(cx.listener(Self::open_selected))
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
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(GridElement {
                                grid: cx.entity(),
                                theme,
                            })
                            .children(tooltip),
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
                            .child(self.render_scrollbar(Axis::Vertical, &theme, cx)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    // Under the pinned gutter: no track, the gutter's rule continues.
                    .child(
                        div()
                            .w(px(self.gutter()))
                            .h(px(SCROLLBAR))
                            .bg(theme.table_header)
                            .border_t_1()
                            .border_r_1()
                            .border_color(theme.grid_line),
                    )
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
