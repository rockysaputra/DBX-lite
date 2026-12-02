//! The grid selection state machine, its frames and its summary.
//!
//! Mirrors `composables/useDataGridSelection.ts` ("US"), `lib/dataGrid/gridSelection.ts` ("GS"),
//! `lib/dataGrid/dataGridSelectionFrames.ts` and `lib/dataGrid/dataGridNavigation.ts`.
//! Coordinates are display coordinates: a display row (after the local sort) and a display
//! column (`ColumnModel::visible` index). The selection is one anchor/focus range plus row,
//! column and discrete-cell sets (`GS:50-88`), never a list of every selected cell: select-all
//! is one range.

use serde_json::Value;
use std::collections::BTreeSet;

use gpui_kit::Modifiers;

use crate::i18n::Locale;

use super::compact::{CellRef, CompactResult};
use super::data_grid::CellBorder;

/// A cell in display coordinates (`CellPosition`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CellPos {
    pub row: usize,
    pub col: usize,
}

impl CellPos {
    pub fn new(row: usize, col: usize) -> Self {
        Self { row, col }
    }
}

/// `CellSelectionRange`, normalized: `start` is the top-left cell, `end` the bottom-right one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    pub start: CellPos,
    pub end: CellPos,
}

impl Range {
    /// `normalizeSelectionRange` (`GS:50-57`).
    pub fn normalized(anchor: CellPos, focus: CellPos) -> Self {
        Self {
            start: CellPos::new(anchor.row.min(focus.row), anchor.col.min(focus.col)),
            end: CellPos::new(anchor.row.max(focus.row), anchor.col.max(focus.col)),
        }
    }

    /// `isCellInSelection` (`GS:84-87`).
    pub fn contains(&self, p: CellPos) -> bool {
        (self.start.row..=self.end.row).contains(&p.row) && (self.start.col..=self.end.col).contains(&p.col)
    }

    /// `dataGridFrameIsMultiCell`.
    pub fn is_multi_cell(&self) -> bool {
        self.start != self.end
    }

    pub fn row_count(&self) -> usize {
        self.end.row - self.start.row + 1
    }

    pub fn col_count(&self) -> usize {
        self.end.col - self.start.col + 1
    }
}

/// What kind of selection is active (`DataGridSelectionKind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionKind {
    Cells,
    Rows,
    Columns,
}

/// The mouse modifiers Vue reads: `shiftKey` and `metaKey || ctrlKey`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    /// `metaKey || ctrlKey`.
    pub cmd: bool,
}

impl Mods {
    pub const NONE: Mods = Mods { shift: false, cmd: false };
    pub const SHIFT: Mods = Mods { shift: true, cmd: false };
    pub const CMD: Mods = Mods { shift: false, cmd: true };

    pub fn from_modifiers(modifiers: &Modifiers) -> Self {
        Self { shift: modifiers.shift, cmd: modifiers.platform || modifiers.control }
    }
}

/// `DataGridNavigationDirection` (`dataGridNavigation.ts:3`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavDirection {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    DocHome,
    DocEnd,
}

impl NavDirection {
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "up" => Self::Up,
            "down" => Self::Down,
            "left" => Self::Left,
            "right" => Self::Right,
            "home" => Self::Home,
            "end" => Self::End,
            "pageUp" => Self::PageUp,
            "pageDown" => Self::PageDown,
            "docHome" => Self::DocHome,
            "docEnd" => Self::DocEnd,
            _ => return None,
        })
    }
}

/// `DataGridNavigationBounds`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub rows: usize,
    pub cols: usize,
    /// Rows moved by one PageUp / PageDown (`gridPageRowCount`, at least 1).
    pub page_rows: usize,
}

/// `DataGridScrollAlignment`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollAlign {
    Nearest,
    Start,
    End,
}

/// The border one cell paints for the selection (`CR:626-645, 716-741`).
pub type FrameKind = CellBorder;

/// `moveDataGridCell` (`dataGridNavigation.ts:54-60`).
fn move_cell(p: CellPos, row_delta: isize, col_delta: isize, bounds: Bounds) -> CellPos {
    let clamp = |value: usize, delta: isize, len: usize| (value as isize + delta).clamp(0, len as isize - 1) as usize;
    CellPos::new(clamp(p.row, row_delta, bounds.rows), clamp(p.col, col_delta, bounds.cols))
}

/// `navigateDataGridCell` (`dataGridNavigation.ts:62-92`); `None` for an empty grid.
pub fn navigate_cell(p: CellPos, direction: NavDirection, bounds: Bounds) -> Option<CellPos> {
    if bounds.rows == 0 || bounds.cols == 0 {
        return None;
    }
    let last_row = bounds.rows - 1;
    let last_col = bounds.cols - 1;
    let page = bounds.page_rows.max(1);
    Some(match direction {
        NavDirection::Up => move_cell(p, -1, 0, bounds),
        NavDirection::Down => move_cell(p, 1, 0, bounds),
        NavDirection::Left => move_cell(p, 0, -1, bounds),
        NavDirection::Right => move_cell(p, 0, 1, bounds),
        NavDirection::Home => CellPos::new(p.row, 0),
        NavDirection::End => CellPos::new(p.row, last_col),
        NavDirection::PageUp => CellPos::new(p.row.saturating_sub(page).min(last_row), p.col),
        NavDirection::PageDown => CellPos::new((p.row + page).min(last_row), p.col),
        NavDirection::DocHome => CellPos::new(0, 0),
        NavDirection::DocEnd => CellPos::new(last_row, last_col),
    })
}

/// `dataGridRowScrollTop` (`dataGridNavigation.ts:39-47`).
pub fn row_scroll_top(row: usize, row_height: f32, viewport: f32, current: f32, align: ScrollAlign) -> f32 {
    let top = row as f32 * row_height;
    let bottom = top + row_height;
    if align == ScrollAlign::Start || top < current {
        return top.max(0.);
    }
    if align == ScrollAlign::End || bottom > current + viewport {
        return (bottom - viewport).max(0.);
    }
    current
}

/// `dataGridPageScrollTop` (`dataGridNavigation.ts:49-52`).
pub fn page_scroll_top(previous_row: usize, row: usize, row_height: f32, current: f32, max: f32) -> f32 {
    let offset = (row as f32 - previous_row as f32) * row_height;
    (current + offset).clamp(0., max.max(0.))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum RowOp {
    #[default]
    Replace,
    Add,
    Remove,
}

/// `RestoredDataGridSelection` (`lib/dataGrid/dataGridSelectionPersistence.ts:50-54`) in display
/// coordinates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RestoredSelection {
    /// Display rows and the row anchor (`anchorRowIndex`).
    Rows {
        rows: Vec<usize>,
        anchor: usize,
    },
    /// Display columns.
    Columns(Vec<usize>),
    Range {
        anchor: CellPos,
        focus: CellPos,
        selecting_all: bool,
    },
    Cells(BTreeSet<CellPos>),
}

/// The selection of one grid (`useDataGridSelection`).
#[derive(Clone, Debug, Default)]
pub struct GridSelection {
    anchor: Option<CellPos>,
    focus: Option<CellPos>,
    /// `selectedCellKeys`: Cmd-toggled cells.
    discrete: BTreeSet<CellPos>,
    /// `selectedRowIds` (query rows: the display index is the id).
    rows: BTreeSet<usize>,
    /// `selectedColumnIndexes` (display columns).
    cols: BTreeSet<usize>,
    /// `isSelectingCells`: a plain cell mouse down until the mouse up.
    selecting_cells: bool,
    /// `isSelectingRows`.
    selecting_rows: bool,
    /// `isSelectingAll`.
    selecting_all: bool,
    last_clicked_row: Option<usize>,
    last_clicked_col: Option<usize>,
    /// `rowSelectionRangeAnchorIndex` / `rowSelectionFocusIndex` / `rowSelectionBaseIds` /
    /// `rowSelectionOperation` of a gutter gesture.
    row_anchor: Option<usize>,
    row_focus: Option<usize>,
    row_base: BTreeSet<usize>,
    row_op: RowOp,
}

impl GridSelection {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn anchor(&self) -> Option<CellPos> {
        self.anchor
    }

    pub fn focus(&self) -> Option<CellPos> {
        self.focus
    }

    /// `selectedRange`.
    pub fn range(&self) -> Option<Range> {
        Some(Range::normalized(self.anchor?, self.focus?))
    }

    pub fn discrete_cells(&self) -> &BTreeSet<CellPos> {
        &self.discrete
    }

    pub fn selected_rows(&self) -> &BTreeSet<usize> {
        &self.rows
    }

    pub fn selected_columns(&self) -> &BTreeSet<usize> {
        &self.cols
    }

    pub fn last_clicked_row(&self) -> Option<usize> {
        self.last_clicked_row
    }

    pub fn last_clicked_column(&self) -> Option<usize> {
        self.last_clicked_col
    }

    /// `isSelectingAll` (the `#` header highlight, `DG:12074`).
    pub fn is_selecting_all(&self) -> bool {
        self.selecting_all
    }

    /// `isSelectingCells`: the summary shows "…" (`DG:5288-5304`).
    pub fn is_dragging(&self) -> bool {
        self.selecting_cells
    }

    /// `isSelectingRows`.
    pub fn is_selecting_rows(&self) -> bool {
        self.selecting_rows
    }

    /// A cell or gutter gesture holds the pointer (document mouse listeners in Vue).
    pub fn pointer_captured(&self) -> bool {
        self.selecting_cells || self.selecting_rows
    }

    // ------------------------------------------------------------------ US primitives

    /// `clearCellSelection` (`US:186-193`); the header freeze and Clear Selection items run it.
    pub(crate) fn clear_cell_selection(&mut self) {
        self.anchor = None;
        self.focus = None;
        self.discrete.clear();
        self.cols.clear();
        self.selecting_cells = false;
        self.selecting_all = false;
    }

    /// `clearRowSelection` (`US:195-199`).
    fn clear_row_selection(&mut self) {
        self.selecting_all = false;
        self.rows.clear();
        self.last_clicked_row = None;
    }

    /// `selectSingleCell` (`US:201-206`).
    fn select_single_cell(&mut self, p: CellPos) {
        self.discrete.clear();
        self.anchor = Some(p);
        self.focus = Some(p);
    }

    /// `extendCellSelectionTo` (`US:363-370`).
    fn extend_to(&mut self, p: CellPos) {
        self.discrete.clear();
        if self.anchor.is_none() {
            self.select_single_cell(p);
            return;
        }
        self.focus = Some(p);
    }

    /// `toggleCellSelection` (`US:372-393`): the first toggle turns the range into keys.
    fn toggle_cell(&mut self, p: CellPos) {
        let mut next = if self.discrete.is_empty() { self.range_keys() } else { std::mem::take(&mut self.discrete) };
        if !next.remove(&p) {
            next.insert(p);
        }
        self.discrete = next;
        self.cols.clear();
        if self.discrete.is_empty() {
            self.anchor = None;
        } else {
            self.anchor = Some(p);
        }
        self.focus = None;
        self.selecting_cells = false;
        self.selecting_all = false;
        self.last_clicked_col = Some(p.col);
    }

    /// `selectedRangeToCellKeys`.
    fn range_keys(&self) -> BTreeSet<CellPos> {
        let Some(range) = self.range() else { return BTreeSet::new() };
        (range.start.row..=range.end.row)
            .flat_map(|row| (range.start.col..=range.end.col).map(move |col| CellPos::new(row, col)))
            .collect()
    }

    /// `finishCellSelection`.
    fn finish_cell_selection(&mut self) {
        self.selecting_cells = false;
    }

    /// `finishRowSelection` (`US:484-500`), without the pointer update (the grid applies it).
    fn finish_row_selection(&mut self) {
        if !self.selecting_rows {
            return;
        }
        self.selecting_rows = false;
        self.last_clicked_row = self.row_anchor.or(self.last_clicked_row);
    }

    /// `finishSelection`.
    fn finish_selection(&mut self) {
        self.finish_cell_selection();
        self.finish_row_selection();
    }

    /// `applyDraggedRowRange` (`US:400-427`).
    fn apply_dragged_row_range(&mut self, focus: usize) {
        if self.row_focus == Some(focus) {
            return;
        }
        let Some(anchor) = self.row_anchor else { return };
        let (anchor, focus_i) = (anchor as isize, focus as isize);
        let (prev_start, prev_end) = match self.row_focus {
            None => (0, -1),
            Some(previous) => (anchor.min(previous as isize), anchor.max(previous as isize)),
        };
        let (next_start, next_end) = (anchor.min(focus_i), anchor.max(focus_i));
        let changed_start = if self.row_focus.is_none() { next_start } else { prev_start.min(next_start) };
        let changed_end = prev_end.max(next_end);
        for index in changed_start..=changed_end {
            let was = index >= prev_start && index <= prev_end;
            let is = index >= next_start && index <= next_end;
            if was == is || index < 0 {
                continue;
            }
            let row = index as usize;
            if is {
                if self.row_op == RowOp::Remove {
                    self.rows.remove(&row);
                } else {
                    self.rows.insert(row);
                }
            } else if self.row_op != RowOp::Replace && self.row_base.contains(&row) {
                self.rows.insert(row);
            } else {
                self.rows.remove(&row);
            }
        }
        self.row_focus = Some(focus);
    }

    /// `selectColumns` (`US:215-226`).
    fn select_columns(&mut self, start: usize, end: usize, merge: bool, rows: usize) {
        if rows == 0 {
            return;
        }
        self.clear_row_selection();
        self.discrete.clear();
        self.anchor = None;
        self.focus = None;
        if !merge {
            self.cols.clear();
        }
        self.cols.extend(start.min(end)..=start.max(end));
    }

    // ------------------------------------------------------------------ gestures

    /// `handleDataCellMousedown` (`US:652-678`): Cmd toggles the cell, Shift extends the range
    /// from the anchor, a plain press selects the cell, sets the anchor and starts a drag.
    pub fn click_cell(&mut self, p: CellPos, mods: Mods) {
        self.clear_row_selection();
        if mods.cmd {
            self.toggle_cell(p);
            return;
        }
        if mods.shift {
            self.extend_to(p);
            return;
        }
        // `beginCellSelection` (`US:609-628`).
        self.finish_selection();
        self.clear_cell_selection();
        self.select_single_cell(p);
        self.selecting_cells = true;
        self.last_clicked_col = Some(p.col);
    }

    /// The pointer moved over `p` during a confirmed drag: `extendCellSelection` (`US:645-650`)
    /// for a cell drag, `applyDraggedRowRange(p.row)` for a gutter drag.
    pub fn drag_to(&mut self, p: CellPos) {
        if self.selecting_rows {
            self.apply_dragged_row_range(p.row);
            return;
        }
        if !self.selecting_cells || self.anchor.is_none() || self.focus == Some(p) {
            return;
        }
        self.focus = Some(p);
    }

    /// The mouse up (`finishSelection`).
    pub fn end_drag(&mut self) {
        self.finish_selection();
    }

    /// The selected rows after the shown rows moved: the grid maps `selectedRowIds` back to display
    /// rows (B6). No rows left is no row selection; the cells are not touched.
    pub(crate) fn replace_rows(&mut self, rows: BTreeSet<usize>) {
        if rows.is_empty() {
            self.clear_row_selection();
        } else {
            self.rows = rows;
        }
    }

    /// `beginRowSelection` (`US:502-528`), the row-number gutter: a plain press selects the row,
    /// Shift ranges from the last clicked row, Cmd adds or removes rows; a drag extends it.
    pub fn click_row(&mut self, row: usize, mods: Mods) {
        self.finish_selection();
        self.clear_cell_selection();
        self.row_anchor = Some(match self.last_clicked_row {
            Some(last) if mods.shift => last,
            _ => row,
        });
        self.row_focus = None;
        self.row_base = self.rows.clone();
        self.row_op = match (mods.cmd, self.row_base.contains(&row)) {
            (false, _) => RowOp::Replace,
            (true, true) => RowOp::Remove,
            (true, false) => RowOp::Add,
        };
        if self.row_op == RowOp::Replace {
            self.rows.clear();
        }
        self.apply_dragged_row_range(row);
        self.selecting_rows = true;
    }

    /// `selectColumn` (`US:228-251`), a header click: plain replaces, Shift ranges from the last
    /// clicked column (merging into a column selection), Cmd toggles.
    pub fn click_column(&mut self, col: usize, mods: Mods, rows: usize) {
        match self.last_clicked_col {
            Some(last) if mods.shift => {
                let merge = !self.cols.is_empty();
                self.select_columns(last, col, merge, rows);
            }
            _ if mods.cmd => {
                self.clear_row_selection();
                self.anchor = None;
                self.focus = None;
                self.discrete.clear();
                if !self.cols.remove(&col) {
                    self.cols.insert(col);
                }
            }
            _ => self.select_columns(col, col, false, rows),
        }
        self.last_clicked_col = Some(col);
    }

    /// `selectAllCells` (`US:351-361`): one range over every cell.
    pub fn select_all(&mut self, rows: usize, cols: usize) {
        if rows == 0 || cols == 0 {
            return;
        }
        self.clear_row_selection();
        self.cols.clear();
        self.discrete.clear();
        self.last_clicked_col = None;
        self.anchor = Some(CellPos::new(0, 0));
        self.focus = Some(CellPos::new(rows - 1, cols - 1));
        self.selecting_all = true;
    }

    /// The keyboard (`DG:8565-8615` `applyCellNavigation` / `navigateSelectedCell`): moves from
    /// the range start (from the focus while extending), selects or extends to the target and
    /// clears the row selection. Returns the target, `None` when nothing moved.
    pub fn navigate(&mut self, direction: NavDirection, extend: bool, bounds: Bounds) -> Option<CellPos> {
        // `dataGridNavigationOrigin(currentSelectedCellPosition(), selectionFocus, extend)`.
        let start = self.range().map(|range| range.start);
        let origin = if extend { self.focus.or(start) } else { start }?;
        let next = navigate_cell(origin, direction, bounds)?;
        if extend {
            self.extend_to(next);
        } else {
            self.select_single_cell(next);
        }
        self.clear_row_selection();
        Some(next)
    }

    /// Drops every selection (a new result, `DG:9702-9703`).
    pub fn clear(&mut self) {
        self.finish_selection();
        self.clear_cell_selection();
        self.clear_row_selection();
    }

    /// `restoreSelectionAfterRefresh` (`DG:5002-5025`) over a cleared selection: rows set
    /// `selectedRowIds` and `lastClickedRowIndex`, columns `selectedColumnIndexes`, a range or
    /// cells go through `restoreCellSelectionState` (`US:537-544`).
    pub(crate) fn restore(&mut self, restored: RestoredSelection) {
        self.clear();
        match restored {
            RestoredSelection::Rows { rows, anchor } => {
                self.rows = rows.into_iter().collect();
                self.last_clicked_row = Some(anchor);
            }
            RestoredSelection::Columns(cols) => self.cols = cols.into_iter().collect(),
            RestoredSelection::Range { anchor, focus, selecting_all } => {
                self.anchor = Some(anchor);
                self.focus = Some(focus);
                self.selecting_all = selecting_all;
            }
            RestoredSelection::Cells(cells) => self.discrete = cells,
        }
    }

    // ------------------------------------------------------------------ queries

    /// `cellIsSelected` (`US:684-688`).
    pub fn contains(&self, p: CellPos) -> bool {
        if !self.discrete.is_empty() {
            return self.discrete.contains(&p);
        }
        if !self.cols.is_empty() {
            return self.cols.contains(&p.col);
        }
        self.range().is_some_and(|range| range.contains(p))
    }

    /// `isRowSelected`.
    pub fn row_selected(&self, row: usize) -> bool {
        self.rows.contains(&row)
    }

    /// `isRowActive` (`DG:5511-5520`): a selected row, or a row of the range unless the range is
    /// whole columns (all rows, not all columns).
    pub fn row_active(&self, row: usize, rows: usize, cols: usize) -> bool {
        if self.row_selected(row) {
            return true;
        }
        let Some(range) = self.range() else { return false };
        let all_rows = range.start.row == 0 && range.end.row + 1 >= rows;
        let all_cols = range.start.col == 0 && range.end.col + 1 >= cols;
        if all_rows && !all_cols {
            return false;
        }
        (range.start.row..=range.end.row).contains(&row)
    }

    /// `columnIsSelected` (`US:690-695`), the header highlight.
    pub fn column_selected(&self, col: usize, rows: usize) -> bool {
        if !self.cols.is_empty() {
            return self.cols.contains(&col);
        }
        self.range().is_some_and(|range| {
            range.start.col <= col && range.end.col >= col && range.start.row == 0 && range.end.row + 1 >= rows
        })
    }

    /// `resolveDataGridSelectionFrames`: the selection as contiguous rectangles; none for a
    /// discrete (Cmd) selection.
    pub fn frames(&self, rows: usize) -> Vec<Range> {
        if !self.discrete.is_empty() {
            return Vec::new();
        }
        if !self.cols.is_empty() {
            let last_row = rows.saturating_sub(1);
            let mut frames: Vec<Range> = Vec::new();
            for &col in &self.cols {
                match frames.last_mut() {
                    Some(frame) if frame.end.col + 1 == col => frame.end.col = col,
                    _ => frames.push(Range { start: CellPos::new(0, col), end: CellPos::new(last_row, col) }),
                }
            }
            return frames;
        }
        self.range().into_iter().collect()
    }

    /// The selection border of `p` (`CR:512, 626-645, 716-741`): a discrete or 1×1 cell gets
    /// the 1 px box; an edge cell of a multi-cell frame the sides of the 1.5 px outer frame.
    pub fn frame_kind(&self, p: CellPos, rows: usize) -> FrameKind {
        if !self.contains(p) {
            return CellBorder::None;
        }
        let frames = self.frames(rows);
        // `dataGridSelectionUsesOuterFrame`.
        if !frames.iter().any(Range::is_multi_cell) {
            return CellBorder::Single;
        }
        let in_frames = |row: isize, col: isize| {
            row >= 0 && col >= 0 && frames.iter().any(|f| f.contains(CellPos::new(row as usize, col as usize)))
        };
        match frames.iter().find(|frame| frame.contains(p)) {
            None => CellBorder::Single,
            Some(frame) if !frame.is_multi_cell() => CellBorder::Single,
            Some(_) => {
                // `dataGridSelectionEdgeMask`.
                let (row, col) = (p.row as isize, p.col as isize);
                let (top, right, bottom, left) = (
                    !in_frames(row - 1, col),
                    !in_frames(row, col + 1),
                    !in_frames(row + 1, col),
                    !in_frames(row, col - 1),
                );
                if top || right || bottom || left {
                    CellBorder::Frame { top, right, bottom, left }
                } else {
                    CellBorder::None
                }
            }
        }
    }

    /// `rowNumberShowsSelectionTint` (`DG:5343-5348`): a frame covers the row and the row
    /// itself is not selected.
    pub fn row_covered(&self, row: usize, rows: usize) -> bool {
        !self.row_selected(row)
            && self.frames(rows).iter().any(|frame| (frame.start.row..=frame.end.row).contains(&row))
    }

    /// `currentSelectedCellPosition` (`DG:8387-8391`): the range start.
    pub fn active(&self) -> Option<CellPos> {
        self.range().map(|range| range.start)
    }

    pub fn kind(&self) -> Option<SelectionKind> {
        if !self.rows.is_empty() {
            Some(SelectionKind::Rows)
        } else if !self.cols.is_empty() {
            Some(SelectionKind::Columns)
        } else if !self.discrete.is_empty() || self.range().is_some() {
            Some(SelectionKind::Cells)
        } else {
            None
        }
    }

    /// `selectedCellCount` (`US:155-181`) over `rows` display rows.
    pub fn cell_count(&self, rows: usize) -> usize {
        if !self.cols.is_empty() {
            return rows * self.cols.len();
        }
        if !self.discrete.is_empty() {
            return self.discrete.len();
        }
        self.range().map_or(0, |range| {
            let end = range.end.row.min(rows.saturating_sub(1));
            if rows == 0 || range.start.row > end {
                0
            } else {
                (end - range.start.row + 1) * range.col_count()
            }
        })
    }

    /// `hasCellSelection`.
    pub fn has_cell_selection(&self, rows: usize) -> bool {
        self.cell_count(rows) > 0
    }

    /// `hasRowSelection`.
    pub fn has_row_selection(&self) -> bool {
        !self.rows.is_empty()
    }

    /// `multiRowCount` (`DG:5280-5285`).
    pub fn multi_row_count(&self) -> usize {
        if self.has_row_selection() {
            return self.rows.len();
        }
        match self.range() {
            Some(range) if range.start.row != range.end.row => range.row_count(),
            _ => 1,
        }
    }

    /// The selected cells as rows of display cells, in Vue's `selectedCells` order
    /// (`US:83-109`): a column selection is every row × the sorted columns, discrete cells are
    /// grouped by row in row-major order, a range is row-major. Calls `f(row, cells)` per row.
    pub fn for_each_selected_row(
        &self,
        rows: usize,
        cols: usize,
        mut f: impl FnMut(usize, &mut dyn Iterator<Item = usize>),
    ) {
        if !self.cols.is_empty() {
            let selected: Vec<usize> = self.cols.iter().copied().filter(|col| *col < cols).collect();
            if selected.is_empty() {
                return;
            }
            for row in 0..rows {
                f(row, &mut selected.iter().copied());
            }
            return;
        }
        if !self.discrete.is_empty() {
            let mut cells = self.discrete.iter().filter(|p| p.row < rows && p.col < cols).peekable();
            while let Some(first) = cells.peek().copied() {
                let row = first.row;
                let mut in_row = Vec::new();
                while let Some(p) = cells.next_if(|p| p.row == row) {
                    in_row.push(p.col);
                }
                f(row, &mut in_row.into_iter());
            }
            return;
        }
        let Some(range) = self.range() else { return };
        if range.start.col >= cols {
            return;
        }
        let end_col = range.end.col.min(cols - 1);
        for row in range.start.row..=range.end.row.min(rows.saturating_sub(1)) {
            if row >= rows {
                break;
            }
            f(row, &mut (range.start.col..=end_col));
        }
    }
}

/// `SelectionSummary` (`GS:30-36`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SelectionSummary {
    pub cells: usize,
    pub rows: usize,
    pub numeric: usize,
    pub sum: f64,
    pub average: Option<f64>,
}

/// `summarizeSelection` (`GS:108-128`) over the selected cells, read in place from the result.
/// `rows` / `cols` are the display row and column counts; `map` takes a display cell to its
/// `(result row, result column)`.
pub fn summarize(
    result: &CompactResult,
    sel: &GridSelection,
    rows: usize,
    cols: usize,
    map: &dyn Fn(CellPos) -> (usize, usize),
) -> SelectionSummary {
    summarize_with(result, sel, rows, cols, map, &|_, _| None)
}

/// [`summarize`] reading the cells the grid shows: `shown(display cell, result column)` is the
/// pending value of an edited cell or of a pending new row (`item.data`, `DG:4430`), `None` where the
/// loaded cell is shown. A pending row maps to `usize::MAX` (no loaded row).
pub fn summarize_with(
    result: &CompactResult,
    sel: &GridSelection,
    rows: usize,
    cols: usize,
    map: &dyn Fn(CellPos) -> (usize, usize),
    shown: &dyn Fn(CellPos, usize) -> Option<Value>,
) -> SelectionSummary {
    let mut summary = SelectionSummary::default();
    // The row's cells are decoded once per row (`CompactRows::cell` rescans from the row start).
    let mut decoded: Vec<CellRef<'_>> = Vec::new();
    sel.for_each_selected_row(rows, cols, |row, cells| {
        summary.rows += 1;
        let mut decoded_row = None;
        for col in cells {
            summary.cells += 1;
            let (result_row, result_col) = map(CellPos::new(row, col));
            if let Some(value) = shown(CellPos::new(row, col), result_col) {
                if let Some(number) = js_numeric_value(&value) {
                    summary.numeric += 1;
                    summary.sum += number;
                }
                continue;
            }
            if decoded_row != Some(result_row) {
                decoded.clear();
                decoded.extend(result.rows.row(result_row));
                decoded_row = Some(result_row);
            }
            if let Some(value) = decoded.get(result_col).copied().and_then(js_numeric) {
                summary.numeric += 1;
                summary.sum += value;
            }
        }
    });
    summary.average = (summary.numeric > 0 && summary.sum.is_finite()).then(|| summary.sum / summary.numeric as f64);
    summary
}

/// `createPendingSelectionSummary` (`GS:130-138`): the counts while a drag is in progress.
pub fn pending_summary(cells: usize, rows: usize) -> SelectionSummary {
    SelectionSummary { cells, rows, ..SelectionSummary::default() }
}

/// The summary's numeric value of a cell: a number, or a non-blank string `Number()` reads as a
/// finite number (`GS:113-117`). Booleans, NULL and JSON do not count.
fn js_numeric(cell: CellRef<'_>) -> Option<f64> {
    let value = match cell {
        CellRef::Number(text) => text.parse::<f64>().ok()?,
        CellRef::Str(text) if !js_trim(text).is_empty() => js_string_to_number(text)?,
        _ => return None,
    };
    value.is_finite().then_some(value)
}

/// [`js_numeric`] for an owned value (an edited cell).
fn js_numeric_value(value: &Value) -> Option<f64> {
    let number = match value {
        Value::Number(number) => number.to_string().parse::<f64>().ok()?,
        Value::String(text) if !js_trim(text).is_empty() => js_string_to_number(text)?,
        _ => return None,
    };
    number.is_finite().then_some(number)
}

/// JS `String.prototype.trim` whitespace (WhiteSpace + LineTerminator).
fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
}

/// JS `Number(string)` (`StringToNumber`): `None` for NaN.
pub(crate) fn js_string_to_number(text: &str) -> Option<f64> {
    let text = js_trim(text);
    if text.is_empty() {
        return Some(0.);
    }
    let radix = |prefix: [&str; 2], radix: u32| {
        prefix.iter().find_map(|p| text.strip_prefix(p)).map(|digits| {
            if digits.is_empty() {
                return None;
            }
            digits.chars().try_fold(0f64, |acc, c| c.to_digit(radix).map(|d| acc * radix as f64 + d as f64))
        })
    };
    if let Some(value) = radix(["0x", "0X"], 16).or_else(|| radix(["0o", "0O"], 8)).or_else(|| radix(["0b", "0B"], 2)) {
        return value;
    }
    match text {
        "Infinity" | "+Infinity" => return Some(f64::INFINITY),
        "-Infinity" => return Some(f64::NEG_INFINITY),
        _ => {}
    }
    // A decimal literal; Rust also reads "inf" / "nan", which JS does not.
    if !text.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.' | b'e' | b'E'))
        || !text.bytes().any(|b| b.is_ascii_digit())
    {
        return None;
    }
    text.parse::<f64>().ok()
}

/// JS `String(number)`.
pub(crate) fn js_f64_text(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value > 0. { "Infinity" } else { "-Infinity" }.to_owned();
    }
    if value == 0. {
        return "0".to_owned();
    }
    let magnitude = value.abs();
    if (1e-6..1e21).contains(&magnitude) {
        // Rust's shortest round-trip Display, never exponential: the same digits as JS.
        return value.to_string();
    }
    let exp = format!("{value:e}");
    match exp.split_once('e') {
        Some((mantissa, power)) if !power.starts_with('-') => format!("{mantissa}e+{power}"),
        _ => exp,
    }
}

/// `(group separator, decimal separator, minimum grouping digits)` of `toLocaleString` for the
/// app locales (ICU/CLDR; Spanish and Italian do not group four-digit numbers).
fn number_symbols(locale: Locale) -> (char, char, usize) {
    match locale {
        Locale::En | Locale::Ja | Locale::Ko | Locale::ZhCn | Locale::ZhTw => (',', '.', 1),
        Locale::Az | Locale::PtBr | Locale::Tr => ('.', ',', 1),
        Locale::Es | Locale::It => ('.', ',', 2),
    }
}

/// `value.toLocaleString(locale, { maximumFractionDigits: 12 })`: the shortest decimal digits
/// rounded half away from zero to 12 places, trailing zeros dropped, the integer part grouped.
fn locale_number(value: f64, locale: Locale) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    let sign = if value.is_sign_negative() && value != 0. { "-" } else { "" };
    if value.is_infinite() {
        return format!("{sign}∞");
    }
    let digits = value.abs().to_string();
    let (int_part, frac_part) = digits.split_once('.').unwrap_or((&digits, ""));
    let mut int_digits: Vec<u8> = int_part.bytes().map(|b| b - b'0').collect();
    let mut frac: Vec<u8> = frac_part.bytes().map(|b| b - b'0').collect();
    if frac.len() > 12 {
        let round_up = frac[12] >= 5;
        frac.truncate(12);
        if round_up {
            let mut carry = true;
            for digit in frac.iter_mut().rev().chain(int_digits.iter_mut().rev()) {
                if !carry {
                    break;
                }
                if *digit == 9 {
                    *digit = 0;
                } else {
                    *digit += 1;
                    carry = false;
                }
            }
            if carry {
                int_digits.insert(0, 1);
            }
        }
    }
    while frac.last() == Some(&0) {
        frac.pop();
    }
    let (group, decimal, min_grouping) = number_symbols(locale);
    let mut out = String::from(sign);
    let len = int_digits.len();
    let grouped = len >= 3 + min_grouping;
    for (index, digit) in int_digits.iter().enumerate() {
        if grouped && index > 0 && (len - index) % 3 == 0 {
            out.push(group);
        }
        out.push((b'0' + digit) as char);
    }
    if !frac.is_empty() {
        out.push(decimal);
        out.extend(frac.iter().map(|digit| (b'0' + digit) as char));
    }
    out
}

/// `formatSelectionAggregate` (`GS:141-144`): an integer prints with `String`, anything else
/// with the locale and at most 12 fraction digits.
pub fn format_aggregate(value: f64, locale: Locale) -> String {
    let value = if value == 0. { 0. } else { value };
    if value.is_finite() && value.fract() == 0. {
        return js_f64_text(value);
    }
    locale_number(value, locale)
}

/// `formatSelectionAverage` (`GS:146-148`): "—" without an average.
pub fn format_average(value: Option<f64>, locale: Locale) -> String {
    match value {
        Some(value) if value.is_finite() => format_aggregate(value, locale),
        _ => "—".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn compact(rows: serde_json::Value) -> CompactResult {
        let value = json!({
            "columns": ["a", "b", "c"], "column_types": [], "rows": rows,
            "affected_rows": 0, "execution_time_ms": 1
        });
        let result: dbx_core::db::QueryResult = serde_json::from_value(value).expect("result");
        CompactResult::from(result)
    }

    fn cells(sel: &GridSelection, rows: usize, cols: usize) -> Vec<(usize, usize)> {
        (0..rows)
            .flat_map(|row| (0..cols).map(move |col| (row, col)))
            .filter(|(row, col)| sel.contains(CellPos::new(*row, *col)))
            .collect()
    }

    #[test]
    fn selection_matches_vue() {
        let mut sel = GridSelection::new();
        // A plain press selects the cell and sets the anchor; a drag extends the range.
        sel.click_cell(CellPos::new(1, 1), Mods::NONE);
        assert!(sel.is_dragging());
        sel.drag_to(CellPos::new(2, 3));
        sel.end_drag();
        assert!(!sel.is_dragging());
        assert_eq!(sel.range(), Some(Range { start: CellPos::new(1, 1), end: CellPos::new(2, 3) }));
        assert_eq!(sel.cell_count(6), 6);
        // Shift extends from the anchor.
        sel.click_cell(CellPos::new(0, 0), Mods::SHIFT);
        assert_eq!(sel.range(), Some(Range { start: CellPos::new(0, 0), end: CellPos::new(1, 1) }));
        // Cmd toggles a discrete cell: the range becomes keys, the cell flips.
        sel.click_cell(CellPos::new(0, 0), Mods::CMD);
        assert_eq!(sel.discrete_cells().len(), 3);
        assert!(!sel.contains(CellPos::new(0, 0)));
        assert_eq!(sel.focus(), None);
        assert_eq!(sel.frame_kind(CellPos::new(1, 1), 6), CellBorder::Single);
        assert!(!sel.row_covered(1, 6), "a discrete selection has no frames");
        // The gutter: a row, Shift a range from it, Cmd toggles.
        sel.click_row(2, Mods::NONE);
        sel.end_drag();
        sel.click_row(4, Mods::SHIFT);
        sel.end_drag();
        assert_eq!(sel.selected_rows().iter().copied().collect::<Vec<_>>(), vec![2, 3, 4]);
        sel.click_row(3, Mods::CMD);
        sel.end_drag();
        assert_eq!(sel.selected_rows().iter().copied().collect::<Vec<_>>(), vec![2, 4]);
        assert_eq!(sel.kind(), Some(SelectionKind::Rows));
        // A gutter drag gives a row range.
        sel.click_row(0, Mods::NONE);
        sel.drag_to(CellPos::new(2, 0));
        sel.end_drag();
        assert_eq!(sel.selected_rows().iter().copied().collect::<Vec<_>>(), vec![0, 1, 2]);
        assert_eq!(sel.last_clicked_row(), Some(0));
        // A header click selects the column; Shift ranges from the last clicked column.
        sel.click_column(1, Mods::NONE, 6);
        sel.click_column(3, Mods::SHIFT, 6);
        assert_eq!(cells(&sel, 1, 4), vec![(0, 1), (0, 2), (0, 3)]);
        assert!(!sel.has_row_selection());
        assert!(sel.column_selected(2, 6));
        assert_eq!(
            sel.frame_kind(CellPos::new(0, 1), 6),
            CellBorder::Frame { top: true, right: false, bottom: false, left: true }
        );
        assert_eq!(sel.frame_kind(CellPos::new(2, 2), 6), CellBorder::None, "inside the frame");
        sel.click_column(2, Mods::CMD, 6);
        assert_eq!(sel.selected_columns().iter().copied().collect::<Vec<_>>(), vec![1, 3]);
        assert_eq!(sel.frames(6).len(), 2);
    }

    #[test]
    fn select_all_is_one_range() {
        let mut sel = GridSelection::new();
        sel.select_all(10_000, 20);
        assert!(sel.is_selecting_all());
        assert_eq!(sel.range(), Some(Range { start: CellPos::new(0, 0), end: CellPos::new(9_999, 19) }));
        assert!(sel.discrete_cells().is_empty() && sel.selected_rows().is_empty() && sel.selected_columns().is_empty());
        assert_eq!(sel.cell_count(10_000), 200_000);
        assert!(sel.column_selected(5, 10_000));
        assert_eq!(sel.frames(10_000).len(), 1);
    }

    #[test]
    fn navigation_matches_vue() {
        let bounds = Bounds { rows: 100, cols: 5, page_rows: 20 };
        let mut sel = GridSelection::new();
        assert_eq!(sel.navigate(NavDirection::Down, false, bounds), None, "no selection, no move");
        sel.click_cell(CellPos::new(0, 0), Mods::NONE);
        sel.end_drag();
        assert_eq!(sel.navigate(NavDirection::Up, false, bounds), Some(CellPos::new(0, 0)), "clamped");
        assert_eq!(sel.navigate(NavDirection::Right, false, bounds), Some(CellPos::new(0, 1)));
        // Shift extends from the focus; the anchor stays.
        assert_eq!(sel.navigate(NavDirection::Down, true, bounds), Some(CellPos::new(1, 1)));
        assert_eq!(sel.navigate(NavDirection::Down, true, bounds), Some(CellPos::new(2, 1)));
        assert_eq!(sel.range(), Some(Range { start: CellPos::new(0, 1), end: CellPos::new(2, 1) }));
        // A plain move starts from the range start.
        assert_eq!(sel.navigate(NavDirection::Down, false, bounds), Some(CellPos::new(1, 1)));
        assert_eq!(sel.navigate(NavDirection::End, false, bounds), Some(CellPos::new(1, 4)));
        assert_eq!(sel.navigate(NavDirection::Home, false, bounds), Some(CellPos::new(1, 0)));
        assert_eq!(sel.navigate(NavDirection::PageDown, false, bounds), Some(CellPos::new(21, 0)));
        assert_eq!(sel.navigate(NavDirection::PageUp, false, bounds), Some(CellPos::new(1, 0)));
        assert_eq!(sel.navigate(NavDirection::DocEnd, false, bounds), Some(CellPos::new(99, 4)));
        assert_eq!(sel.navigate(NavDirection::PageDown, false, bounds), Some(CellPos::new(99, 4)));
        assert_eq!(sel.navigate(NavDirection::DocHome, false, bounds), Some(CellPos::new(0, 0)));
        // Navigation clears a row selection; a row selection alone does not move.
        sel.click_row(3, Mods::NONE);
        sel.end_drag();
        assert_eq!(sel.navigate(NavDirection::Down, false, bounds), None);
        // Scroll offsets (`dataGridRowScrollTop` / `dataGridPageScrollTop`).
        assert_eq!(row_scroll_top(30, 26., 260., 0., ScrollAlign::Nearest), 31. * 26. - 260.);
        assert_eq!(row_scroll_top(3, 26., 260., 0., ScrollAlign::Nearest), 0.);
        assert_eq!(row_scroll_top(3, 26., 260., 200., ScrollAlign::Nearest), 78.);
        assert_eq!(row_scroll_top(3, 26., 260., 0., ScrollAlign::End), 0.);
        assert_eq!(page_scroll_top(0, 20, 26., 0., 1000.), 520.);
        assert_eq!(page_scroll_top(10, 0, 26., 100., 1000.), 0.);
    }

    #[test]
    fn summary_matches_vue() {
        let result = compact(json!([[1, "12", ""], [null, true, "abc"], [2.5, " 3 ", "9007199254740993"],]));
        let mut sel = GridSelection::new();
        sel.select_all(3, 3);
        let summary = summarize(&result, &sel, 3, 3, &|p| (p.row, p.col));
        assert_eq!((summary.cells, summary.rows), (9, 3));
        // 1, "12", 2.5, " 3 " and the big integer string; "" / NULL / true / "abc" do not count.
        assert_eq!(summary.numeric, 5);
        assert_eq!(summary.sum, 1. + 12. + 2.5 + 3. + 9_007_199_254_740_992.);
        let en = Locale::En;
        assert_eq!(format_aggregate(18.0, en), "18");
        assert_eq!(format_aggregate(123_456_789.0, en), "123456789", "an integer sum has no separators");
        assert_eq!(format_aggregate(1234.5, en), "1,234.5");
        assert_eq!(format_aggregate(-0.0, en), "0");
        assert_eq!(format_aggregate(0.1 + 0.2, en), "0.3");
        assert_eq!(format_aggregate(1.000_000_000_000_5, en), "1.000000000001");
        assert_eq!(format_aggregate(1234.5, Locale::Es), "1234,5");
        assert_eq!(format_aggregate(12345.25, Locale::Es), "12.345,25");
        assert_eq!(format_aggregate(1234.5, Locale::PtBr), "1.234,5");
        assert_eq!(format_average(None, en), "—");
        assert_eq!(format_average(Some(2.5), en), "2.5");
        // A single text cell: no numeric value, no average.
        let mut one = GridSelection::new();
        one.click_cell(CellPos::new(1, 2), Mods::NONE);
        one.end_drag();
        let summary = summarize(&result, &one, 3, 3, &|p| (p.row, p.col));
        assert_eq!((summary.cells, summary.numeric, summary.average), (1, 0, None));
        assert_eq!(js_string_to_number("0x10"), Some(16.));
        assert_eq!(js_string_to_number("1e3"), Some(1000.));
        assert_eq!(js_string_to_number("inf"), None);
        assert_eq!(js_string_to_number("-0x10"), None);
    }
}
