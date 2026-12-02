//! The result grid entity (`components/grid/DataGrid.vue`, "DG" below): it owns the
//! gpui-component `TableState`, the column model, the grid settings and the grid's events.
//! Later P2.5 tasks add the selection (Task 4), the header (Task 5), the toolbar (Task 6) and
//! the footer (Task 8); this task paints the body.
//!
//! Focus: the `DataGrid` root holds the focus handle and the `DataGrid` key context (Vue's
//! `tabindex="0"` root, `DG:11514-11529`). The inner `TableState` never takes focus: a mouse
//! down is captured at the root, which focuses itself and stops the table's own focus-on-click,
//! so gpui-component's row keys stay inactive.

use crate::workspace::metrics::{ds, rem_scale};
use std::cell::{Ref, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use dbx_core::models::connection::DatabaseType;
use gpui_kit::component::table::{TableEvent, TableState};
use gpui_kit::{
    canvas, div, point, prelude::*, px, App, Bounds as PixelBounds, Context, DispatchPhase, Entity, EventEmitter,
    FocusHandle, Focusable, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, Render, Subscription, Window,
};

use crate::i18n::{I18n, Locale};
use crate::query::results::OutputView;
use crate::settings::editor::EditorSettingsView;
use crate::theme::DbxTheme;

use super::columns::{all_null_columns, column_order_keys};
use super::compact::CompactResult;
use super::copy::copy_selection;
use super::delegate::{
    current_grid_settings, grid_cell_font, result_table, GridData, ResultGridDelegate, GRID_ROW_HEIGHT,
};
use super::layout_store;
use super::selection::{
    format_aggregate, format_average, page_scroll_top, pending_summary, row_scroll_top, summarize_with, Bounds,
    CellPos, GridSelection, Mods, NavDirection, ScrollAlign, SelectionSummary,
};
use super::settings::GridSettings;
use super::widths::{
    max_row_number, measure_text, measurement_signature, semibold, structure_signature, WidthStateCache,
};
// Task 5: header sort, menus, resize.
use super::header::{copy_text, render_dropdown, HeaderDropdown, HeaderState, ResizeDrag};
use super::menus::{
    compact_column_menu, gate_later_plans, header_grid_menu, sort_menu, to_menu_items, GridMenuAction, GridMenuEntry,
    HeaderGridMenu, HeaderMenuContext,
};
use super::sort::{sorted_row_indexes, SortDir, SortMode, SortState};
use super::widths::{auto_fit_width, preset, resize_width, sample_rows};
// P2.6 Task 5: inline editing.
use super::edit::pending::{PendingChanges, RowRef};
use super::edit::state::{EditState, EditTarget, EditView};
use dbx_core::sql_editability::QueryEditabilityReason;

/// `GRID_SELECTION_DRAG_THRESHOLD_PX` (`US:51`): a press only becomes a drag past 12 px.
const DRAG_THRESHOLD: f32 = 12.;
/// `AUTO_SCROLL_EDGE_SIZE` / `AUTO_SCROLL_MAX_SPEED` (`US:44-45`).
const AUTO_SCROLL_EDGE: f32 = 40.;
const AUTO_SCROLL_MAX_SPEED: f32 = 28.;
/// One `requestAnimationFrame` tick of the drag autoscroll.
const AUTO_SCROLL_FRAME: Duration = Duration::from_millis(16);

/// `context` prop of `DataGrid.vue`: `"results"` for query results, `"table-data"` for a data tab
/// (`CA:2342`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GridContext {
    #[default]
    Results,
    TableData,
}

impl GridContext {
    pub fn as_str(self) -> &'static str {
        match self {
            GridContext::Results => "results",
            GridContext::TableData => "table-data",
        }
    }

    /// Whether an Export menu offers the "with SQL" items: `props.context === "results" &&
    /// !!(props.exportSql || props.sql)?.trim()` (`DG:7533`, `DG:11262`, `DG:11276`). A data tab
    /// carries its page SQL but never shows them.
    pub fn export_with_sql(self, sql: &str) -> bool {
        self == GridContext::Results && !sql.trim().is_empty()
    }
}

/// `ColumnIndexKind` without `"none"` (`lib/dataGrid/dataGridColumnIndexIcon.ts:4`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexKind {
    Primary,
    Unique,
    Index,
}

/// Per result column header metadata (Ruling R6): query results pass `None` until P2.6.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HeaderMeta {
    pub comments: Vec<String>,
    pub index_kinds: Vec<Option<IndexKind>>,
    pub nullable: Vec<Option<bool>>,
    /// Table metadata types; the result type wins when it is set (`CT:83-92`).
    pub full_types: Vec<String>,
}

/// What a grid shows: the one shared result plus the props of `DataGrid.vue` it reads.
#[derive(Clone)]
pub struct GridSource {
    pub result: Arc<CompactResult>,
    pub db_type: Option<DatabaseType>,
    pub header_meta: Option<HeaderMeta>,
    /// Rows before this page (`pageOffset`).
    pub page_offset: usize,
    pub page_size: usize,
    /// `allRowsLoaded`.
    pub all_rows_loaded: bool,
    /// `columnLayoutScopeKey`: the saved column layout (`layout_store::scope_key`).
    pub layout_scope: Option<String>,
    /// `columnWidthCacheKey`: the in-memory width cache (`dataGridColumnWidthState.ts`).
    pub width_cache_key: Option<String>,
    pub sql: String,
    pub context: GridContext,
    /// `resultGridRevision`: Vue re-keys (remounts) the `DataGrid` when it changes (a new run,
    /// `QS:4711`). A refresh keeps it, so the grid can restore its state over the new rows.
    pub revision: u64,
    /// The save target; `Some` exactly when the grid is editable (`editable`, `CA:1900`, `CA:2341`).
    pub edit: Option<EditTarget>,
    /// `queryEditabilityReason`: why a query result is read-only (the "Read-only result" badge).
    pub read_only_reason: Option<QueryEditabilityReason>,
    /// `mongoCollectionGrid`: the Mongo cell codec (`document::values`) draws, edits, copies and exports the
    /// cells; set by the document browser only (R12).
    pub mongo_collection_grid: bool,
}

impl GridSource {
    /// A source over `result` with the defaults of a single, unpaged query result.
    pub fn new(result: Arc<CompactResult>) -> Self {
        Self {
            result,
            db_type: None,
            header_meta: None,
            page_offset: 0,
            page_size: 100,
            all_rows_loaded: true,
            layout_scope: None,
            width_cache_key: None,
            sql: String::new(),
            context: GridContext::Results,
            revision: 0,
            edit: None,
            read_only_reason: None,
            mongo_collection_grid: false,
        }
    }
}

/// What the grid asks of its owner (`DataGrid.vue` emits).
#[derive(Clone, Debug, PartialEq)]
pub enum DataGridEvent {
    /// `emit("reload", offset, limit)`.
    Reload { offset: usize, limit: usize },
    /// `emit("paginate", offset, limit)`.
    Paginate { offset: usize, limit: usize },
    /// `countTotalRows`.
    CountTotalRows,
    /// `emit("selectView", view)`.
    SelectView(OutputView),
    /// Enter in the WHERE or ORDER BY input, or the cross (`applyWhereFilter` /
    /// `applyOrderBySearch`, `DG:6079-6155`): go to page one and rebuild the SQL with these texts.
    /// The structured filters (Task 8) are combined by the owner (`combineWhereInputs`).
    ApplyConditions { where_input: String, order_by: String },
    /// A database sort (`onSort` with mode `database`, `useDataGridActions.ts:394-`): the result
    /// column `column_index` named `column`, `None` clears it.
    SortDatabase { column: String, column_index: usize, direction: Option<SortDir> },
    /// The pending overlay changed (an edit, Set NULL, undo / redo, a discard): `count` is
    /// `pendingChangeCount`, `generation` its `pendingChangesVersion` (`touchPendingChanges`).
    /// Task 6 hangs the save state, the preview debounce and the tab marker on it.
    PendingChanged { count: usize, generation: u64 },
    /// The `editTableStructure` shortcut in a table-data grid (`openTableStructureEditor`,
    /// `DG:8797-8802`); the owner knows the table and the initial tab.
    EditTableStructure,
}

/// `CrosshairTarget` (`lib/dataGrid/crosshairHighlight.ts:12-18`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CrosshairTarget {
    /// Display row.
    pub row: usize,
    /// Display column (`visibleColIdx`).
    pub display_col: usize,
    pub row_axis: bool,
    pub col_axis: bool,
}

/// The selection border of one cell (`CR:626-645, 716-741`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CellBorder {
    #[default]
    None,
    /// A single or a discrete (Ctrl) cell: a 1 px `primary` box.
    Single,
    /// An edge cell of a multi-cell range: the sides of the 1.5 px outer frame it carries.
    Frame { top: bool, right: bool, bottom: bool, left: bool },
}

/// The paint hook the selection (Task 4) and search (Task 9) implement. Rows are display rows,
/// `display_col` is a display column, `actual_col` a result column (Vue's search keys use it).
pub trait GridOverlay {
    /// `rowCellsUseSelectionVisual`.
    fn row_selected(&self, _row: usize) -> bool {
        false
    }
    /// `cellIsSelected`.
    fn cell_selected(&self, _row: usize, _display_col: usize) -> bool {
        false
    }
    /// `dataGridFrameCoversRow` (the gutter tint).
    fn row_in_range(&self, _row: usize) -> bool {
        false
    }
    fn cell_border(&self, _row: usize, _display_col: usize) -> CellBorder {
        CellBorder::None
    }
    fn search_match(&self, _row: usize, _actual_col: usize) -> bool {
        false
    }
    fn current_search_match(&self, _row: usize, _actual_col: usize) -> bool {
        false
    }
    /// `columnIsSelected`: the header cell gets `data-grid-header-cell--selected`.
    fn column_selected(&self, _display_col: usize) -> bool {
        false
    }
    /// `isSelectingAll`: the `#` header cell gets `data-grid-header-cell--selected`.
    fn all_selected(&self) -> bool {
        false
    }
    /// `isRowActive` from the selection (`DG:5511-5520`), besides `GridMarks::active_row`.
    fn row_active(&self, _row: usize) -> bool {
        false
    }
}

/// The selection as the paint hook (`CR:151-155, 447-462, 512-535, 626-645, 716-741`).
struct SelectionOverlay {
    selection: Rc<RefCell<GridSelection>>,
    /// Display rows (the column frames span them).
    rows: usize,
    /// Display columns.
    cols: usize,
    search: Rc<RefCell<super::search::SearchMarks>>,
}

impl GridOverlay for SelectionOverlay {
    fn search_match(&self, row: usize, actual_col: usize) -> bool {
        self.search.borrow().contains(row, actual_col)
    }
    fn current_search_match(&self, row: usize, actual_col: usize) -> bool {
        self.search.borrow().is_current(row, actual_col)
    }
    fn row_active(&self, row: usize) -> bool {
        self.selection.borrow().row_active(row, self.rows, self.cols)
    }
    fn row_selected(&self, row: usize) -> bool {
        self.selection.borrow().row_selected(row)
    }
    fn cell_selected(&self, row: usize, display_col: usize) -> bool {
        self.selection.borrow().contains(CellPos::new(row, display_col))
    }
    fn row_in_range(&self, row: usize) -> bool {
        self.selection.borrow().row_covered(row, self.rows)
    }
    fn cell_border(&self, row: usize, display_col: usize) -> CellBorder {
        self.selection.borrow().frame_kind(CellPos::new(row, display_col), self.rows)
    }
    fn column_selected(&self, display_col: usize) -> bool {
        self.selection.borrow().column_selected(display_col, self.rows)
    }
    fn all_selected(&self) -> bool {
        self.selection.borrow().is_selecting_all()
    }
}

/// The selection summary of the footer (`DG:5288-5304`).
#[derive(Clone, Debug, PartialEq)]
pub struct SummaryText {
    pub summary: SelectionSummary,
    /// `selectionSummarySumText`: "…" while a cell drag is in progress.
    pub sum: String,
    /// `selectionSummaryAverageText`.
    pub average: String,
}

/// A press in the body or the gutter until its mouse up (Vue's document listeners).
struct DragState {
    down: Point<Pixels>,
    pointer: Point<Pixels>,
    /// `selectionDragConfirmed`.
    confirmed: bool,
    autoscrolling: bool,
}

/// `selectionScrollVelocity` (`US:552-560`).
fn scroll_velocity(pointer: f32, start: f32, end: f32) -> f32 {
    if pointer < start + AUTO_SCROLL_EDGE {
        return -AUTO_SCROLL_MAX_SPEED * ((start + AUTO_SCROLL_EDGE - pointer) / AUTO_SCROLL_EDGE).min(1.);
    }
    if pointer > end - AUTO_SCROLL_EDGE {
        return AUTO_SCROLL_MAX_SPEED * ((pointer - (end - AUTO_SCROLL_EDGE)) / AUTO_SCROLL_EDGE).min(1.);
    }
    0.
}

/// Per-frame marks the paint reads besides the data.
#[derive(Clone, Default)]
pub struct GridMarks {
    /// `isRowActive`.
    pub active_row: Option<usize>,
    /// The crosshair target; painted only while `dataGridCrosshairHighlight` is on.
    pub crosshair: Option<CrosshairTarget>,
    pub overlay: Option<Rc<dyn GridOverlay>>,
    /// Cells hover only when editable (`cellCanHover: canEditCellItem`, `DG:7101, 3807`); the
    /// read-only P2.5 grid never is.
    pub editable: bool,
    /// The cell under the pointer (display row, result column): the detail button shows there.
    pub detail_hover: Option<(usize, usize)>,
    /// The cell the detail panel shows: its button stays (`cellDetailButtonVisible`, `DG:5432-5435`).
    pub detail_pinned: Option<(usize, usize)>,
    /// The pending overlay, the editability and the open editor (P2.6 Task 5). With it, a cell
    /// hovers when `canEditCellItem` holds instead of by `editable`.
    pub edit: Option<EditView>,
    /// `highlightedColumnIndex` (`DG:1882`): the result column Go to column just jumped to; its
    /// header draws as selected for [`GO_TO_HIGHLIGHT`].
    pub highlighted_column: Option<usize>,
}

/// How long the jumped-to header stays highlighted (`DG:2169`).
pub const GO_TO_HIGHLIGHT: Duration = Duration::from_millis(1400);

/// The source minus the rows (those live once, in [`GridData`]).
pub(super) struct SourceMeta {
    pub(super) db_type: Option<DatabaseType>,
    header_meta: Option<HeaderMeta>,
    page_offset: usize,
    page_size: usize,
    all_rows_loaded: bool,
    layout_scope: Option<String>,
    width_cache_key: Option<String>,
    sql: String,
    context: GridContext,
    revision: u64,
    pub(super) mongo: bool,
}

impl SourceMeta {
    #[allow(clippy::type_complexity)]
    fn split(source: GridSource) -> (Arc<CompactResult>, Self, (Option<EditTarget>, Option<QueryEditabilityReason>)) {
        let GridSource {
            result,
            db_type,
            header_meta,
            page_offset,
            page_size,
            all_rows_loaded,
            layout_scope,
            width_cache_key,
            sql,
            context,
            revision,
            edit,
            read_only_reason,
            mongo_collection_grid,
        } = source;
        (
            result,
            Self {
                db_type,
                header_meta,
                page_offset,
                page_size,
                all_rows_loaded,
                layout_scope,
                width_cache_key,
                sql,
                context,
                revision,
                mongo: mongo_collection_grid,
            },
            (edit, read_only_reason),
        )
    }
}

pub struct DataGrid {
    pub(super) data: Rc<GridData>,
    pub(super) meta: SourceMeta,
    pub(super) table: Entity<TableState<ResultGridDelegate>>,
    pub(super) focus: FocusHandle,
    /// `createDataGridColumnStructureSignature` of the columns the model belongs to.
    structure: String,
    /// `createDataGridColumnMeasurementSignature` the widths were computed for.
    measurement: String,
    /// The widths came from Vue's estimate (no window yet): the next measured pass re-inits them.
    provisional: bool,
    /// The last rebuild had no window: the next frame rebuilds with one (measures, grows).
    unmeasured: bool,
    /// `allNullColumnCount` source: the all-NULL flags of one result, computed once (the cached
    /// `Arc` pins the pointer, so `set_source` to another result invalidates it).
    all_null_cache: RefCell<Option<(Arc<CompactResult>, Rc<[bool]>)>>,
    /// Shared with the paint overlay; mutated only here.
    pub(super) selection: Rc<RefCell<GridSelection>>,
    /// Bumped on every selection or data change (keys the summary cache).
    pub(super) selection_generation: u64,
    /// Bumped by each Go to column jump: only the latest timer clears the highlight.
    highlight_generation: u64,
    summary_cache: RefCell<Option<(u64, SelectionSummary)>>,
    drag: Option<DragState>,
    /// The sort, header dropdowns, resize and header context menu (Task 5, `header.rs`).
    pub(super) header: HeaderState,
    _subscriptions: Vec<Subscription>,
    /// The toolbar row (`toolbar.rs`, Task 6).
    pub(super) toolbar: super::toolbar::ToolbarState,
    /// The WHERE / ORDER BY controls of the toolbar (`query_controls.rs`, P2.6 Task 3).
    pub(super) query_controls: super::query_controls::QueryControls,
    /// The local-sort permutation (`sortTabResultLocally`); `data.row_order` is this composed with the
    /// search filter (`sortedRows`, `DG:4310-4322`).
    pub(super) sort_order: Option<Arc<[u32]>>,
    /// The search bar and its matches (`useDataGridSearch`, Task 9).
    pub(super) search: super::search::SearchState,
    /// The read-only cell detail panel (Task 9).
    pub(super) detail: super::cell_detail::DetailState,
    /// The status bar (`footer.rs`, Task 8).
    pub(super) footer: super::footer::FooterState,
    /// What an in-place refresh restores over the new rows (`refresh_state.rs`).
    pub(super) refresh_restore: super::refresh_state::RefreshRestore,
    /// The Export menu's setup and the export in flight (`export/mod.rs`, P2.6 Task 9).
    pub(super) export: super::export::ExportState,
    /// The pending overlay, the editability and the open cell editor (P2.6 Task 5).
    pub(super) edit: EditState,
    /// Save / Commit, the save banner, the row-status filter and the SQL preview (P2.6 Task 6).
    pub(super) save: super::edit::save::SaveState,
    /// Add Row, the row context menu and paste (P2.6 Task 7).
    pub(super) rows: super::edit::row_actions::RowActionState,
    /// The structured filter builder, the column filters and the cell Filter submenu (P2.6 Task 8).
    pub(super) filters: super::filter::FilterRuntime,
    /// `sort_order` with the in-grid value filters applied (`localFilteredRows` over `sortedRows`);
    /// the search filter runs over this. `None` is the result's own order.
    pub(super) base_order: Option<Arc<[u32]>>,
}

impl EventEmitter<DataGridEvent> for DataGrid {}

impl Focusable for DataGrid {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl DataGrid {
    pub fn new(source: GridSource, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (result, meta, (target, reason)) = SourceMeta::split(source);
        let mut edit = EditState::default();
        edit.configure(target, reason, &result);
        let settings = current_grid_settings(cx);
        let mut data = GridData::derive(result.clone(), meta.db_type, meta.header_meta.as_ref(), settings);
        data.mongo = meta.mongo;
        let data = Rc::new(data);
        let mut delegate = ResultGridDelegate::from_data(data.clone());
        delegate.grid = Some(cx.weak_entity());
        let table = cx.new(|cx| {
            TableState::new(delegate, window, cx)
                .row_selectable(false)
                .cell_selectable(false)
                .col_selectable(false)
                .col_resizable(false)
                // The header drag reorders columns (`TableDelegate::move_column`, Task 5).
                .col_movable(true)
                .sortable(false)
        });
        let subscriptions = vec![
            cx.observe_global::<EditorSettingsView>(|this, cx| {
                let result = this.data.result.clone();
                this.rebuild(result, None, cx);
                // The search mode is a setting: a filter and a highlight give different views.
                this.search_settings_changed(cx);
                cx.notify();
            }),
            // `dbx:ui-scale-applied`: the columns take window px, so they are rebuilt at the new
            // rem (the model's widths are design px and stay).
            cx.observe_global::<crate::workspace::ui_scale::UiScaleApplied>(|this, cx| {
                this.push_data(cx);
                cx.notify();
            }),
            // gpui-component frames a right-clicked row (state.rs:2505-2517); Vue does not.
            cx.subscribe(&table, |_, table, event: &TableEvent, cx| {
                if matches!(event, TableEvent::RightClickedRow(_)) {
                    table.update(cx, |table, cx| table.set_right_clicked_row(None, cx));
                }
            }),
        ];
        let mut grid = Self {
            data,
            meta,
            table,
            focus: cx.focus_handle(),
            structure: String::new(),
            measurement: String::new(),
            provisional: true,
            unmeasured: true,
            all_null_cache: RefCell::new(None),
            selection: Rc::default(),
            selection_generation: 0,
            highlight_generation: 0,
            summary_cache: RefCell::default(),
            drag: None,
            header: HeaderState::new(cx),
            toolbar: super::toolbar::ToolbarState::new(window, cx),
            query_controls: super::query_controls::QueryControls::new(window, cx),
            sort_order: None,
            search: super::search::SearchState::new(window, cx),
            detail: super::cell_detail::DetailState::default(),
            footer: super::footer::FooterState::new(window, cx),
            refresh_restore: Default::default(),
            export: Default::default(),
            edit,
            save: Default::default(),
            rows: Default::default(),
            filters: super::filter::FilterRuntime::new(window, cx),
            base_order: None,
            _subscriptions: subscriptions,
        };
        grid.rebuild(result, Some(window), cx);
        grid
    }

    /// A new result for the same grid (a page, a refresh). With the same columns the widths,
    /// order and hidden columns stay (Vue keeps its column state across `result` changes and
    /// only grows widths, `UR:93-109`). The `props.result` watcher (`DG:9655-9717`) always drops
    /// the selection and the detail panel (`DG:9702-9708`); a new page or a new run then scrolls
    /// to the top (`DG:9694-9700`). An in-place refresh (armed by [`Self::refresh`] and answered
    /// with the same `revision`) instead restores the selection, the detail panel and the
    /// viewport over the new rows (`DG:9715-9717`, `refresh_state.rs`).
    pub fn set_source(&mut self, source: GridSource, cx: &mut Context<Self>) {
        let (result, meta, (target, reason)) = SourceMeta::split(source);
        let new_rows = !Arc::ptr_eq(&result, &self.data.result);
        let revision = meta.revision;
        let same_result = self.meta.revision == revision && self.data.result.columns == result.columns;
        self.meta = meta;
        let restore = if new_rows { self.refresh_restore.take_armed(revision) } else { None };
        if new_rows {
            // Pending changes name rows by index: other rows drop them (`dataGridRowsIdentityChanged`,
            // `useDataGridEditor.ts:183`), and the open editor goes with its row.
            self.drop_editor();
            let previous = self.data.result.clone();
            let had_changes = !self.edit.pending.borrow().is_empty();
            let discarded = self.edit.pending.borrow_mut().discard_if_rows_changed(Some(&previous), &result, None);
            if had_changes && discarded {
                let pending = self.edit.pending.borrow();
                cx.emit(DataGridEvent::PendingChanged { count: pending.count(), generation: pending.generation() });
            }
            if discarded {
                // `discardChanges` -> `touchPendingChanges`: the save banner goes, the open preview
                // shows the (now empty) changes (P2.6 Task 6).
                self.save.error = None;
                self.edit.save_error = false;
                self.schedule_preview_refresh(cx);
            }
        }
        self.edit.configure(target, reason, &result);
        if new_rows {
            self.reset_selection();
            // The new rows arrive unsorted (`executeTabSql` drops `resultLocalSortOriginalRows`,
            // `QS:5709-5712`), so the local sort goes (`clearResultNavigationState`, `QS:1515-1525`).
            // A database sort is the owner's SQL: the rows come back in order and the arrow stays
            // while the result is the same one (`tab.resultSort*` survive `executeTabSql`).
            if !(same_result && self.header.sort.mode == SortMode::Database && self.header.sort.column.is_some()) {
                self.header.sort = SortState::cleared();
            }
            self.sort_order = None;
            Rc::make_mut(&mut self.data).row_order = None;
            // The value filters stay while the columns do (`localColumnFilters` is component state).
            let previous_columns = self.data.result.columns.clone();
            self.keep_local_filters_for(&previous_columns, &result.columns);
        }
        self.rebuild(result, None, cx);
        if new_rows {
            self.recompute_base();
            if restore.is_none() {
                self.table.update(cx, |table, cx| table.scroll_to_row(0, cx));
            }
            // The search text stays; its matches and filter belong to the new rows.
            self.rerun_search(cx);
            if let Some(snapshot) = restore {
                self.restore_after_refresh(snapshot, cx);
            }
        }
        cx.notify();
    }

    pub fn result(&self) -> &Arc<CompactResult> {
        &self.data.result
    }

    pub fn columns(&self) -> &super::columns::ColumnModel {
        &self.data.columns
    }

    pub fn settings(&self) -> &GridSettings {
        &self.data.settings
    }

    pub fn sql(&self) -> &str {
        &self.meta.sql
    }

    pub fn context(&self) -> GridContext {
        self.meta.context
    }

    /// `rowNumberWidth`.
    pub fn gutter_width(&self) -> f32 {
        self.data.gutter_width
    }

    /// The inner table (scrolling; the selection and header tasks drive it too).
    pub fn table(&self) -> &Entity<TableState<ResultGridDelegate>> {
        &self.table
    }

    /// Changes the paint marks (active row, crosshair target, selection/search overlay).
    pub fn update_marks(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut GridMarks)) {
        self.table.update(cx, |table, cx| {
            f(&mut table.delegate_mut().marks);
            cx.notify();
        });
    }

    /// Scrolls so `row` is the top row (applied on the next frame).
    pub fn scroll_to_row(&mut self, row: usize, cx: &mut Context<Self>) {
        self.table.update(cx, |table, cx| table.scroll_to_row(row, cx));
    }

    pub fn db_type(&self) -> Option<DatabaseType> {
        self.meta.db_type
    }

    /// The local-sort permutation, display row → result row; `None` is the identity. Shared, not
    /// copied: the copy and the summary map display rows through it.
    pub fn row_order(&self) -> Option<Arc<[u32]>> {
        self.data.row_order.clone()
    }

    /// The selection (display coordinates).
    pub fn selection(&self) -> Ref<'_, GridSelection> {
        self.selection.borrow()
    }

    /// The rows shown: the composed sort + search-filter view (`displayItems`, `DG:4310-4322`), the
    /// count the selection, the copy, the summary and the footer read.
    pub fn display_rows(&self) -> usize {
        self.data.display_rows()
    }

    /// Display columns.
    pub fn display_cols(&self) -> usize {
        self.data.columns.visible().len()
    }

    /// Changes the selection and repaints.
    pub fn update_selection<R>(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut GridSelection) -> R) -> R {
        let out = f(&mut self.selection.borrow_mut());
        self.selection_changed(cx);
        out
    }

    fn selection_changed(&mut self, cx: &mut Context<Self>) {
        self.selection_generation += 1;
        self.table.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    /// The footer's selection summary (`DG:5288-5304`): `None` without a cell selection, the
    /// counts and "…" while a cell drag is in progress, else SUM / AVG of the numeric cells.
    pub fn selection_summary(&self, cx: &App) -> Option<SummaryText> {
        let sel = self.selection.borrow();
        let rows = self.display_rows();
        if !sel.has_cell_selection(rows) {
            return None;
        }
        if sel.is_dragging() {
            let summary = pending_summary(sel.cell_count(rows), sel.multi_row_count());
            return Some(SummaryText { summary, sum: "…".to_owned(), average: "…".to_owned() });
        }
        let cached = (*self.summary_cache.borrow()).filter(|(generation, _)| *generation == self.selection_generation);
        let summary = cached.map(|(_, summary)| summary).unwrap_or_else(|| {
            let columns = &self.data.columns;
            // The cells as shown: through the display map (pending rows) and the pending edits.
            let map = |p: CellPos| (self.data.data_row(p.row), columns.visible().get(p.col).copied().unwrap_or(p.col));
            let pending = self.edit.pending.borrow();
            let shown = |p: CellPos, col: usize| {
                let row = self.row_ref_at(p.row)?;
                match row {
                    RowRef::New(_) => Some(pending.value(row, col).cloned().unwrap_or(serde_json::Value::Null)),
                    RowRef::Source(_) => pending.value(row, col).cloned(),
                }
            };
            let summary = summarize_with(&self.data.result, &sel, rows, self.display_cols(), &map, &shown);
            *self.summary_cache.borrow_mut() = Some((self.selection_generation, summary));
            summary
        });
        // `toLocaleString(undefined)` is the webview's language; the app locale stands in for it.
        let locale = cx.try_global::<I18n>().map_or(Locale::En, |i18n| i18n.locale());
        Some(SummaryText {
            sum: format_aggregate(summary.sum, locale),
            average: format_average(summary.average, locale),
            summary,
        })
    }

    // ---------------------------------------------------------------- mouse

    /// A left press on a body cell (`handleDataCellMousedown`, `US:652-678`; canvas hit-test
    /// `DG:6586-6607`).
    pub(crate) fn cell_mouse_down(
        &mut self,
        p: CellPos,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The editor overlay keeps its presses (`@mousedown.stop`, `DG:12640`).
        if self.edit.editing.is_some() && self.edit.bounds.contains(event.position) {
            return;
        }
        let mods = Mods::from_modifiers(&event.modifiers);
        // `prepareDataCellMouseDown`: a cell press ends a pending batch paste target.
        self.rows.paste_row = None;
        self.update_selection(cx, |sel| sel.click_cell(p, mods));
        if event.click_count >= 2 && mods == Mods::default() {
            // `onCanvasDblClick` (`DG:6851-6868`): the second press opens the editor.
            self.drag = None;
            self.update_selection(cx, |sel| sel.end_drag());
            self.edit_on_double_click(p, window, cx);
            return;
        }
        self.begin_drag(event.position);
    }

    /// A left press on the row-number gutter (`onRowNumberMouseDown` → `beginRowSelection`).
    pub(crate) fn gutter_mouse_down(&mut self, row: usize, event: &MouseDownEvent, cx: &mut Context<Self>) {
        let mods = Mods::from_modifiers(&event.modifiers);
        self.update_selection(cx, |sel| sel.click_row(row, mods));
        // `batchAppendPasteRowId = item.isNew ? item.id : null` (`DG:8716-8718`).
        self.rows.paste_row = self.row_ref_at(row).filter(|row| matches!(row, RowRef::New(_)));
        self.begin_drag(event.position);
    }

    /// A header click (`onHeaderClick` → `selectColumn`, `DG:2394-2396`).
    pub(crate) fn header_click(&mut self, display_col: usize, mods: Mods, cx: &mut Context<Self>) {
        let rows = self.display_rows();
        self.update_selection(cx, |sel| sel.click_column(display_col, mods, rows));
    }

    /// `selectAllCells`: the `#` header (`DG:12076`) and `Mod+A`.
    pub fn select_all_cells(&mut self, cx: &mut Context<Self>) {
        let (rows, cols) = (self.display_rows(), self.display_cols());
        self.update_selection(cx, |sel| sel.select_all(rows, cols));
    }

    fn begin_drag(&mut self, position: Point<Pixels>) {
        let captured = self.selection.borrow().pointer_captured();
        self.drag =
            captured.then_some(DragState { down: position, pointer: position, confirmed: false, autoscrolling: false });
    }

    /// `confirmSelectionDrag` (`US:435-441`). `scale` is the UI scale: the threshold is design px.
    fn confirm_drag(&mut self, position: Point<Pixels>, scale: f32) -> bool {
        let Some(drag) = self.drag.as_mut() else { return false };
        if !drag.confirmed {
            let (dx, dy) = (f32::from(position.x - drag.down.x) / scale, f32::from(position.y - drag.down.y) / scale);
            if dx.hypot(dy) < DRAG_THRESHOLD {
                return false;
            }
            drag.confirmed = true;
        }
        drag.pointer = position;
        true
    }

    /// The pointer moved while a press is held (`handleSelectionPointerMove` /
    /// `handleRowSelectionPointerMove`).
    fn drag_move(&mut self, position: Point<Pixels>, pressed: Option<MouseButton>, cx: &mut Context<Self>) {
        if self.drag.is_none() {
            return;
        }
        // `primaryMouseButtonReleased`.
        if pressed != Some(MouseButton::Left) {
            self.finish_drag(None, cx);
            return;
        }
        if !self.confirm_drag(position, rem_scale(cx)) {
            return;
        }
        self.update_from_pointer(cx);
        self.start_autoscroll(cx);
    }

    /// The mouse up (`finishCellSelection` / `finishRowSelection(event)`, which applies the
    /// pointer of a confirmed row drag first).
    fn finish_drag(&mut self, position: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        if self.drag.is_none() {
            return;
        }
        let scale = rem_scale(cx);
        if self.selection.borrow().is_selecting_rows() && position.is_some_and(|p| self.confirm_drag(p, scale)) {
            self.update_from_pointer(cx);
        }
        self.drag = None;
        self.update_selection(cx, |sel| sel.end_drag());
    }

    /// `updateSelectionFromPointer` / `updateRowSelectionFromPointer`.
    fn update_from_pointer(&mut self, cx: &mut Context<Self>) {
        let Some(pointer) = self.drag.as_ref().map(|drag| drag.pointer) else { return };
        let target = if self.selection.borrow().is_selecting_rows() {
            self.row_from_point(pointer, cx).map(|row| CellPos::new(row, 0))
        } else {
            self.cell_from_point(pointer, cx)
        };
        if let Some(target) = target {
            self.update_selection(cx, |sel| sel.drag_to(target));
        }
    }

    /// The body viewport with its scroll top and left, in design px (R1): window coordinates over
    /// the UI scale, the space Vue's zoomed canvas works in (rows are `GRID_ROW_HEIGHT`, columns
    /// their model widths). Pointer positions go through [`Self::design_point`] before use.
    pub(super) fn body_viewport(&self, cx: &App) -> Option<(PixelBounds<Pixels>, f32, f32)> {
        let s = rem_scale(cx);
        let table = self.table.read(cx);
        let vertical = table.vertical_scroll_handle.0.borrow();
        let bounds = vertical.base_handle.bounds();
        if bounds.size.height <= px(0.) {
            return None;
        }
        let bounds = PixelBounds {
            origin: point(bounds.origin.x / s, bounds.origin.y / s),
            size: gpui_kit::size(bounds.size.width / s, bounds.size.height / s),
        };
        let top = -f32::from(vertical.base_handle.offset().y) / s;
        let left = -f32::from(table.horizontal_scroll_handle.offset().x) / s;
        Some((bounds, top, left))
    }

    /// A window point in design px (over the UI scale), for [`Self::body_viewport`] math.
    fn design_point(position: Point<Pixels>, cx: &App) -> Point<Pixels> {
        let s = rem_scale(cx);
        point(position.x / s, position.y / s)
    }

    /// `canvasColumnAt` (`DG:6567-6579`).
    fn column_at(&self, content_x: f32) -> Option<usize> {
        if content_x < 0. {
            return None;
        }
        let mut right = 0.;
        for (display, actual) in self.data.columns.visible().iter().enumerate() {
            right += self.data.columns.width(*actual);
            if content_x < right {
                return Some(display);
            }
        }
        None
    }

    /// `dataGridCellFromClientPoint` (`DG:6447-6460`): the point clamped into the body.
    fn cell_from_point(&self, position: Point<Pixels>, cx: &App) -> Option<CellPos> {
        let position = Self::design_point(position, cx);
        let (rect, top, left) = self.body_viewport(cx)?;
        let gutter = self.data.gutter_width;
        let (l, r, t, b) =
            (f32::from(rect.left()), f32::from(rect.right()), f32::from(rect.top()), f32::from(rect.bottom()));
        let x = (r - 1.).min((l + gutter + 1.).max(f32::from(position.x)));
        let y = (b - 1.).min((t + 1.).max(f32::from(position.y)));
        let row = ((top + y - t) / GRID_ROW_HEIGHT).floor();
        if row < 0. || row as usize >= self.display_rows() {
            return None;
        }
        // Frozen columns ignore the horizontal scroll (`canvasHitTest`, `DG:6596-6603`).
        let viewport_x = x - l - gutter;
        let frozen = self.data.columns.frozen();
        let frozen_width: f32 =
            self.data.columns.visible().iter().take(frozen).map(|col| self.data.columns.width(*col)).sum();
        let content_x = if frozen > 0 && viewport_x < frozen_width { viewport_x } else { left + viewport_x };
        let col = self.column_at(content_x)?;
        Some(CellPos::new(row as usize, col))
    }

    /// `dataGridRowFromClientPoint` (`DG:6471-6481`).
    fn row_from_point(&self, position: Point<Pixels>, cx: &App) -> Option<usize> {
        let position = Self::design_point(position, cx);
        let (rect, top, _) = self.body_viewport(cx)?;
        let (t, b) = (f32::from(rect.top()), f32::from(rect.bottom()));
        let y = (b - 1.).min((t + 1.).max(f32::from(position.y)));
        let row = ((top + y - t) / GRID_ROW_HEIGHT).floor();
        (row >= 0. && (row as usize) < self.display_rows()).then_some(row as usize)
    }

    /// Sets the body scroll offsets (design px, as [`Self::body_viewport`] reports them), clamped
    /// to the content (the canvas scroller's limits); the handles take window px.
    pub(super) fn set_scroll(&mut self, top: Option<f32>, left: Option<f32>, cx: &mut Context<Self>) {
        // Frozen columns sit in their own fixed container (`Column::fixed_left`), outside the
        // horizontally scrolling content.
        let frozen = self.data.columns.frozen();
        let content_width: f32 =
            self.data.columns.visible().iter().skip(frozen).map(|col| self.data.columns.width(*col)).sum();
        let rows = self.display_rows();
        let s = rem_scale(cx);
        self.table.update(cx, |table, cx| {
            if let Some(top) = top {
                let vertical = table.vertical_scroll_handle.0.borrow();
                let viewport = f32::from(vertical.base_handle.bounds().size.height) / s;
                let max = (rows as f32 * GRID_ROW_HEIGHT - viewport).max(0.);
                let offset = vertical.base_handle.offset();
                vertical.base_handle.set_offset(point(offset.x, px(-top.clamp(0., max) * s)));
            }
            if let Some(left) = left {
                let handle = &table.horizontal_scroll_handle;
                let max = (content_width - f32::from(handle.bounds().size.width) / s).max(0.);
                let offset = handle.offset();
                handle.set_offset(point(px(-left.clamp(0., max) * s), offset.y));
            }
            cx.notify();
        });
    }

    /// `runSelectionAutoScroll` (`US:567-590`) once per frame while it keeps scrolling.
    fn start_autoscroll(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.as_mut() else { return };
        if drag.autoscrolling {
            return;
        }
        drag.autoscrolling = true;
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(AUTO_SCROLL_FRAME).await;
            let again = this.update(cx, |this, cx| this.autoscroll_step(cx)).unwrap_or(false);
            if !again {
                let _ = this.update(cx, |this, _| {
                    if let Some(drag) = this.drag.as_mut() {
                        drag.autoscrolling = false;
                    }
                });
                break;
            }
        })
        .detach();
    }

    /// One autoscroll frame: scrolls by the edge velocity, re-applies the pointer and reports
    /// whether the scroll moved.
    fn autoscroll_step(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(pointer) = self.drag.as_ref().map(|drag| drag.pointer) else { return false };
        let (selecting_cells, selecting_rows) = {
            let sel = self.selection.borrow();
            (sel.is_dragging(), sel.is_selecting_rows())
        };
        if !selecting_cells && !selecting_rows {
            return false;
        }
        let Some((rect, top, left)) = self.body_viewport(cx) else { return false };
        let pointer = Self::design_point(pointer, cx);
        let dx = if selecting_cells {
            scroll_velocity(f32::from(pointer.x), f32::from(rect.left()), f32::from(rect.right()))
        } else {
            0.
        };
        let dy = scroll_velocity(f32::from(pointer.y), f32::from(rect.top()), f32::from(rect.bottom()));
        self.set_scroll(Some(top + dy), Some(left + dx), cx);
        self.update_from_pointer(cx);
        self.body_viewport(cx).is_some_and(|(_, new_top, new_left)| new_top != top || new_left != left)
    }

    // ---------------------------------------------------------------- keyboard

    /// `gridPageRowCount` (`DG:8589-8596`).
    fn page_row_count(&self, cx: &App) -> usize {
        self.body_viewport(cx)
            .map_or(1, |(rect, _, _)| ((f32::from(rect.size.height) / GRID_ROW_HEIGHT).floor() as usize).max(1))
    }

    /// `moveSelectedCell` / `navigateSelectedCell` (`DG:8575-8615`): moves or extends the
    /// selection and scrolls the target into view.
    pub fn navigate(&mut self, direction: NavDirection, extend: bool, cx: &mut Context<Self>) -> bool {
        let bounds =
            Bounds { rows: self.display_rows(), cols: self.display_cols(), page_rows: self.page_row_count(cx) };
        let origin = {
            let sel = self.selection.borrow();
            let start = sel.range().map(|range| range.start);
            if extend {
                sel.focus().or(start)
            } else {
                start
            }
        };
        let Some(next) = self.update_selection(cx, |sel| sel.navigate(direction, extend, bounds)) else {
            return false;
        };
        let align = match direction {
            NavDirection::DocHome => ScrollAlign::Start,
            NavDirection::DocEnd => ScrollAlign::End,
            _ => ScrollAlign::Nearest,
        };
        let previous_page_row = matches!(direction, NavDirection::PageUp | NavDirection::PageDown)
            .then(|| origin.map(|origin| origin.row))
            .flatten();
        self.scroll_cell_into_view(next, align, previous_page_row, cx);
        true
    }

    /// `scrollCellIntoView` canvas branch (`DG:8395-8470`): the column to its nearest edge
    /// (`scrollGridColumnIntoView`), the row by `dataGridRowScrollTop` / `dataGridPageScrollTop`.
    pub(super) fn scroll_cell_into_view(
        &mut self,
        p: CellPos,
        align: ScrollAlign,
        previous_page_row: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        if p.col >= self.data.columns.frozen() {
            // Table column 0 is the gutter.
            self.table.update(cx, |table, cx| table.scroll_to_col(p.col + 1, cx));
        }
        let rows = self.display_rows();
        let Some((rect, top, _)) = self.body_viewport(cx) else {
            self.table.update(cx, |table, cx| table.scroll_to_row(p.row, cx));
            return;
        };
        let target = p.row.min(rows.saturating_sub(1));
        let viewport = f32::from(rect.size.height);
        let next = match previous_page_row {
            None => row_scroll_top(target, GRID_ROW_HEIGHT, viewport, top, align),
            Some(previous) => {
                page_scroll_top(previous, target, GRID_ROW_HEIGHT, top, rows as f32 * GRID_ROW_HEIGHT - viewport)
            }
        };
        self.set_scroll(Some(next), None, cx);
    }

    /// `onGridKeydown` (`DG:8793-8937`): arrows, Home/End (Mod: the grid's first/last cell),
    /// PageUp/PageDown (Shift extends), `Mod+C` and `Mod+A`.
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let mods = keystroke.modifiers;
        let cmd = mods.platform || mods.control;
        let shift = mods.shift;
        let plain_clipboard = cmd && !mods.alt && !shift;
        // The open cell editor owns the keys (`@keydown.stop`, `DG:12686`).
        if self.edit.editing.is_some() {
            return;
        }
        // `isEditTableStructureShortcut` (`DG:8797-8802`), checked first: a table-data grid whose
        // dialect can edit structure. Vue skips a native clipboard target (an input); here the grid
        // itself must hold the focus, so the toolbar inputs keep their keys.
        if self.context() == GridContext::TableData
            && self.focus.is_focused(window)
            && crate::structure::capabilities::can_edit_table_structure(self.db_type())
            && super::edit::row_actions::shortcut_matches(event, "editTableStructure", "Mod+Shift+D", cx)
        {
            cx.emit(DataGridEvent::EditTableStructure);
            cx.stop_propagation();
            return;
        }
        // `isGoToColumnShortcut` + `openGoToColumn` (`DG:8803-8807`) and
        // `handleGridPaginationShortcut` (`DG:8808`): like Vue's, skipped while an input (the
        // toolbar's, the search bar) has the key.
        if self.focus.is_focused(window) {
            if super::edit::row_actions::shortcut_matches(event, "goToColumn", "", cx)
                && self.open_go_to_column(window, cx)
            {
                cx.stop_propagation();
                return;
            }
            if self.pagination_shortcut(event, cx) {
                cx.stop_propagation();
                return;
            }
        }
        // `isFocusSearchShortcut` (`DG:8810-8813`): Mod+F opens the search bar.
        if self.search_shortcut(event, window, cx) {
            cx.stop_propagation();
            return;
        }
        // `isSaveShortcut` (`DG:8844-8851`): the configured `saveSql` (Mod+S) saves when Save is
        // enabled; otherwise the key goes on (the app's own Save SQL).
        if super::edit::save::is_save_shortcut(event, cx) {
            if self.save_from_shortcut(cx) {
                cx.stop_propagation();
            }
            return;
        }
        // `undoGridChange` / `redoGridChange` (`DG:8819-8834`): Mod+Z, Shift+Mod+Z and Ctrl+Y.
        if cmd && keystroke.key == "z" {
            if if shift { self.redo(cx) } else { self.undo(cx) } {
                cx.stop_propagation();
            }
            return;
        }
        if mods.control && !mods.platform && keystroke.key == "y" {
            if self.redo(cx) {
                cx.stop_propagation();
            }
            return;
        }
        // `Mod+N` adds a row (`DG:8836-8843`).
        if cmd && !shift && keystroke.key == "n" {
            if self.can_insert_rows() {
                self.add_row(window, cx);
                cx.stop_propagation();
            }
            return;
        }
        // `isCopyCurrentRowShortcut` / `isDeleteCurrentRowShortcut` (`DG:8852-8859`): clone and delete
        // the selected or current rows.
        if super::edit::row_actions::shortcut_matches(event, "copyCurrentRow", "Mod+D", cx)
            && self.copy_current_row(window, cx)
        {
            cx.stop_propagation();
            return;
        }
        if super::edit::row_actions::shortcut_matches(event, "deleteCurrentRow", "Delete", cx)
            && self.delete_current_row(cx)
        {
            cx.stop_propagation();
            return;
        }
        // `dataGridInlineBulkEditValue` + `beginInlineBulkEdit` (`DG:8913-8918`): typing over a
        // multi-cell selection edits them all at once.
        let selected_cells = self.selection.borrow().cell_count(self.display_rows());
        let modified = mods.platform || mods.control || mods.alt;
        if let Some(initial) = super::edit::state::inline_bulk_edit_value(
            keystroke.key.as_str(),
            keystroke.key_char.as_deref(),
            modified,
            selected_cells,
        ) {
            if self.begin_inline_bulk_edit(initial, window, cx) {
                cx.stop_propagation();
                return;
            }
        }
        let handled = match keystroke.key.as_str() {
            // `editSelectedCell` (`DG:8919-8922`).
            "enter" => self.edit_selected_cell(window, cx),
            // `LightDropdownMenu` `onKeydown`: Escape closes an open header dropdown.
            "escape" if self.header.dropdown.is_some() => {
                self.close_header_dropdown(cx);
                true
            }
            "up" => self.navigate(NavDirection::Up, shift, cx),
            "down" => self.navigate(NavDirection::Down, shift, cx),
            "left" => self.navigate(NavDirection::Left, shift, cx),
            "right" => self.navigate(NavDirection::Right, shift, cx),
            "home" => self.navigate(if cmd { NavDirection::DocHome } else { NavDirection::Home }, shift, cx),
            "end" => self.navigate(if cmd { NavDirection::DocEnd } else { NavDirection::End }, shift, cx),
            "pageup" => self.navigate(NavDirection::PageUp, shift, cx),
            "pagedown" => self.navigate(NavDirection::PageDown, shift, cx),
            "c" if plain_clipboard => {
                // `DG:8926-8931`: needs a cell or row selection.
                let rows = self.display_rows();
                let has = {
                    let sel = self.selection.borrow();
                    sel.has_cell_selection(rows) || sel.has_row_selection()
                };
                if has {
                    copy_selection(self, cx).detach();
                }
                has
            }
            // `cutSelection` (`DG:8938-8943`).
            "x" if plain_clipboard => self.cut_selection(cx),
            // `claimDataGridPaste` (`DG:7948-7960`): the grid's paste, never the webview's.
            "v" if plain_clipboard => {
                self.paste_shortcut(window, cx);
                true
            }
            "a" if plain_clipboard => {
                // `claimDataGridSelectAll` (`dataGridClipboard.ts:33-37`): native without data.
                let has_data = self.display_rows() > 0;
                if has_data {
                    self.select_all_cells(cx);
                }
                has_data
            }
            _ => false,
        };
        if handled {
            cx.stop_propagation();
        }
    }

    /// Rebuilds the data from `result`, the source and the current settings, and hands it to
    /// the table. Without a window the header names and row numbers use Vue's estimate and the
    /// next frame measures them.
    fn rebuild(&mut self, result: Arc<CompactResult>, window: Option<&Window>, cx: &mut Context<Self>) {
        let settings = current_grid_settings(cx);
        let font = grid_cell_font(&settings, cx);
        let size = settings.font_size;
        let mut data = GridData::derive(result, self.meta.db_type, self.meta.header_meta.as_ref(), settings);
        data.page_offset = self.meta.page_offset;
        data.row_order = self.data.row_order.clone();
        data.mongo = self.meta.mongo;

        let structure = structure_signature(&data.result.columns, &data.result.column_types);
        let measurement = measurement_signature(
            data.settings.density,
            data.settings.compact_header_actions,
            size,
            data.settings.font_family.as_deref().unwrap_or(""),
        );
        let header_font = semibold(font.clone());
        // Header names at weight 600 (`DG:2216-2224`), row numbers at 400 (`DG:3081-3089`).
        let measure_header =
            |text: &str| window.and_then(|window| measure_text(window, text, header_font.clone(), size));
        let measure_number = |text: &str| window.and_then(|window| measure_text(window, text, font.clone(), size));
        let measured = window.is_some();
        let new_structure = structure != self.structure;

        if new_structure {
            let needed = data.needed_widths(&measure_header);
            data.columns.reset_widths(&needed);
            if measured {
                self.load_cached_widths(&mut data, &structure, &measurement, cx);
            }
            self.provisional = !measured;
        } else {
            data.columns = self.data.columns.clone();
            if measurement != self.measurement || (self.provisional && measured) {
                // `initColumnWidths(true)` for a new font or density, or the first measured frame.
                let needed = data.needed_widths(&measure_header);
                data.columns.reset_widths(&needed);
                if measured {
                    self.load_cached_widths(&mut data, &structure, &measurement, cx);
                }
                self.provisional = !measured;
            } else if measured {
                let needed = data.needed_widths(&measure_header);
                data.columns.grow_widths(&needed);
            }
        }
        self.unmeasured = !measured;

        // `applyNullColumnVisibility` (`useDataGridColumnLayout.ts:346-353`); the scan runs only
        // while the setting is on.
        if data.settings.hide_null_columns {
            let flags: Rc<[bool]> = if Arc::ptr_eq(&data.result, &self.data.result) {
                self.all_null_flags()
            } else {
                all_null_columns(&data.result).into()
            };
            data.columns.apply_all_null(&flags, true);
        } else if data.columns.null_columns_hidden() {
            data.columns.apply_all_null(&[], false);
        }

        let page_size = self.meta.page_size.max(1);
        let max = max_row_number(
            data.settings.infinite_scroll,
            self.meta.all_rows_loaded,
            self.meta.page_offset / page_size + 1,
            page_size,
            data.result.rows.len(),
        );
        data.set_gutter(max, &measure_number);

        if measured {
            self.save_cached_widths(&data, &structure, &measurement, cx);
        }
        let load_layout = new_structure && self.meta.layout_scope.is_some();
        self.structure = structure;
        self.measurement = measurement;
        self.data = Rc::new(data);
        self.push_data(cx);
        if load_layout {
            self.load_layout(cx);
        }
    }

    pub(super) fn push_data(&mut self, cx: &mut Context<Self>) {
        self.sync_display_map();
        let data = self.data.clone();
        let edit_view = self.edit.view();
        let editable = self.edit.editable();
        self.selection_generation += 1;
        let overlay: Rc<dyn GridOverlay> = Rc::new(SelectionOverlay {
            selection: self.selection.clone(),
            rows: data.display_rows(),
            search: self.search.marks.clone(),
            cols: data.columns.visible().len(),
        });
        let (sort, header_busy) = (self.header.sort, self.header.resize.is_some());
        let pinned = self.detail_target();
        let scale = rem_scale(cx);
        self.table.update(cx, |table, cx| {
            table.delegate_mut().scale = scale;
            table.delegate_mut().marks.overlay = Some(overlay);
            table.delegate_mut().marks.edit = Some(edit_view);
            table.delegate_mut().marks.editable = editable;
            table.delegate_mut().sort = sort;
            table.delegate_mut().marks.detail_pinned = pinned;
            table.delegate_mut().header_busy = header_busy;
            table.delegate_mut().set_data(data);
            table.refresh(cx);
            cx.notify();
        });
    }

    /// `loadDataGridColumnWidthState` over the visible columns.
    fn load_cached_widths(&self, data: &mut GridData, structure: &str, measurement: &str, cx: &mut App) {
        let Some(key) = self.meta.width_cache_key.as_deref() else { return };
        let visible = data.columns.visible().to_vec();
        let Some(snapshot) = cx.default_global::<WidthStateCache>().load(key, structure, measurement, &visible) else {
            return;
        };
        for (col, width) in visible.iter().zip(snapshot.widths) {
            if let Some(width) = width {
                data.columns.set_width(*col, width, snapshot.user_sized.contains(col));
            }
        }
    }

    /// `saveDataGridColumnWidthState` over the visible columns.
    fn save_cached_widths(&self, data: &GridData, structure: &str, measurement: &str, cx: &mut App) {
        let Some(key) = self.meta.width_cache_key.as_deref() else { return };
        let visible = data.columns.visible().to_vec();
        let widths: Vec<f32> = visible.iter().map(|col| data.columns.width(*col)).collect();
        let user_sized: BTreeSet<usize> =
            visible.iter().copied().filter(|col| data.columns.is_user_sized(*col)).collect();
        cx.default_global::<WidthStateCache>().save(key, structure, measurement, &visible, &widths, &user_sized);
    }

    /// `loadColumnLayout` + `loadFrozenColumnCount` for the layout scope, applied when the rows
    /// arrive (read lazily on the runtime, `layout_store`).
    fn load_layout(&mut self, cx: &mut Context<Self>) {
        let Some(scope) = self.meta.layout_scope.clone() else { return };
        let keys = column_order_keys(&self.data.result.columns, &self.data.result.columns);
        let layout = layout_store::load(&scope, &keys, cx);
        let frozen = layout_store::load_frozen(&scope, cx);
        let structure = self.structure.clone();
        cx.spawn(async move |this, cx| {
            let (layout, frozen) = (layout.await, frozen.await);
            let _ = this.update(cx, |this, cx| {
                if this.structure != structure {
                    return;
                }
                let data = Rc::make_mut(&mut this.data);
                data.columns.apply_layout(&keys, &layout.unwrap_or_default());
                data.columns.set_frozen(frozen);
                this.push_data(cx);
                cx.notify();
            });
        })
        .detach();
    }
}

// ---------------------------------------------------------------- header (Task 5)

/// `databaseSortSupportedForDatabase` (`dataGridSort.ts:12-14`).
fn database_sort_supported(db_type: Option<DatabaseType>) -> bool {
    db_type != Some(DatabaseType::Cassandra)
}

impl DataGrid {
    /// The sort state (`useDataGridSort`).
    pub fn sort_state(&self) -> SortState {
        self.header.sort
    }

    /// Asks the owner to re-run the statement sorted on result column `col` (`onSort`, mode
    /// `database`), or unsorted for `None`.
    fn emit_database_sort(&mut self, col: usize, direction: Option<SortDir>, cx: &mut Context<Self>) {
        let column = self.data.result.columns.get(col).cloned().unwrap_or_default();
        cx.emit(DataGridEvent::SortDatabase { column, column_index: col, direction });
    }

    /// `applyColumnSort` (`DG:5968-5992`) for result column `col`. A local sort holds the row
    /// permutation (`sortTabResultLocally`, `QS:2099-2130`); `None` clears the sort. The new display
    /// order is a new result to the selection (`DG:9702-9703`) and scrolls to the top
    /// (`resetGridVerticalScroll(true)`). A database sort only marks the column: the owner re-runs
    /// the statement sorted (`DataGridEvent::SortDatabase`) and the rows arrive in order.
    pub fn apply_sort(&mut self, col: usize, direction: Option<SortDir>, mode: SortMode, cx: &mut Context<Self>) {
        // `if (getIsResizing()) return`.
        if self.header.resize.is_some() {
            return;
        }
        let order: Option<Arc<[u32]>> = match direction {
            Some(direction) => {
                self.header.sort = SortState::sorted(col, direction, mode);
                (mode == SortMode::Local).then(|| {
                    let column_type = self.data.result.column_types.get(col).map(String::as_str);
                    Arc::from(sorted_row_indexes(&self.data.result, col, direction, column_type))
                })
            }
            None => {
                self.header.sort = SortState::cleared();
                None
            }
        };
        self.reset_selection();
        self.sort_order = order;
        // The value filters keep their rows under the new order (`localFilteredRows`).
        self.recompute_base();
        Rc::make_mut(&mut self.data).row_order = self.base_order.clone();
        self.push_data(cx);
        self.table.update(cx, |table, cx| table.scroll_to_row(0, cx));
        // The filter and the matches run over the new order (`sortedRows` -> `displayItems`).
        self.rerun_search(cx);
        cx.notify();
    }

    /// Opens or closes a header dropdown (`LightDropdownMenu` `toggle`).
    pub(crate) fn toggle_header_dropdown(
        &mut self,
        actual: usize,
        kind: HeaderDropdown,
        anchor: PixelBounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let open = self.header.dropdown.is_some_and(|(col, which, _)| col == actual && which == kind);
        self.header.dropdown = (!open).then_some((actual, kind, anchor));
        if !open {
            let display = self.data.columns.visible().iter().position(|col| *col == actual);
            self.header.target = display.map(|display| (display, actual));
        }
        cx.notify();
    }

    pub(crate) fn close_header_dropdown(&mut self, cx: &mut Context<Self>) {
        if self.header.dropdown.take().is_some() {
            cx.notify();
        }
    }

    /// The open dropdown's rows: `sortMenuItems` (`DG:839-862`) or `compactColumnActionMenuItems`
    /// (`DG:1340-1353`, no formatter applies and results have no server filter).
    pub fn header_dropdown_entries(&self) -> Vec<GridMenuEntry> {
        let Some((actual, kind, _)) = self.header.dropdown else { return Vec::new() };
        let mut entries = match kind {
            HeaderDropdown::Sort => sort_menu(&self.header.sort, actual, database_sort_supported(self.meta.db_type)),
            HeaderDropdown::Actions => compact_column_menu(false, false, self.can_use_server_column_filter()),
        };
        gate_later_plans(&mut entries, true);
        entries
    }

    /// `columnIsExclusivelySelected` (`US:702-707`).
    fn column_exclusively_selected(&self, display: usize) -> bool {
        let sel = self.selection.borrow();
        if !sel.selected_columns().is_empty() {
            return sel.selected_columns().contains(&display);
        }
        sel.range().is_some_and(|range| {
            range.start.col == display
                && range.end.col == display
                && range.start.row == 0
                && range.end.row + 1 >= self.display_rows()
        })
    }

    /// `selectedColumnNamesForCopy` (`DG:9740-9745`): the selected columns' names in display order.
    fn selected_column_names(&self) -> Vec<String> {
        let visible = self.data.columns.visible();
        let sel = self.selection.borrow();
        sel.selected_columns()
            .iter()
            .filter_map(|display| visible.get(*display))
            .filter_map(|actual| self.data.result.columns.get(*actual).cloned())
            .collect()
    }

    /// The menu rows of a header right-click (`DG:11298-11470` with `onHeaderContext`).
    pub fn header_menu_entries(&self, display: usize) -> Vec<GridMenuEntry> {
        let rows = self.display_rows();
        let sel = self.selection.borrow();
        let menu = HeaderGridMenu {
            column: HeaderMenuContext {
                header_column: true,
                // `contextColumn` comes from a body cell; a header right-click clears it.
                context_column: false,
                can_copy_alter_sql: false,
                can_filter: false,
                has_sort: self.header.sort.column.is_some(),
                sort_mode: self.header.sort.mode,
                database_sort_enabled: database_sort_supported(self.meta.db_type),
                frozen_count: self.data.columns.frozen(),
                context_visible_col: Some(display),
                has_column_selection: !sel.selected_columns().is_empty(),
                selected_column_names: sel
                    .selected_columns()
                    .iter()
                    .filter(|col| **col < self.data.columns.visible().len())
                    .count(),
            },
            has_cell_selection: sel.has_cell_selection(rows),
            results_with_sql: self.meta.context.export_with_sql(&self.meta.sql),
            multi_row: sel.multi_row_count() > 1,
            editable: self.edit.editable(),
            has_editable_selection: false,
            cell: false,
            copy: None,
            rows: Vec::new(),
            rows_trailing_separator: false,
        };
        drop(sel);
        let menu = HeaderGridMenu { has_editable_selection: self.selection_has_editable_cells(), ..menu };
        let mut entries = header_grid_menu(&menu);
        gate_later_plans(&mut entries, true);
        entries
    }

    /// `onHeaderContext` (`DG:9723-9732`): selects the column unless it alone is selected, then
    /// opens the grid's context menu at the pointer.
    pub(crate) fn open_header_context_menu(
        &mut self,
        display: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.header.dropdown = None;
        let Some(actual) = self.data.columns.visible().get(display).copied() else { return };
        if !self.column_exclusively_selected(display) {
            let rows = self.display_rows();
            self.update_selection(cx, |sel| sel.click_column(display, Mods::default(), rows));
        }
        self.header.target = Some((display, actual));
        self.rows.context_cell = None;
        let items = to_menu_items(&self.header_menu_entries(display), cx);
        self.header.menu.update(cx, |menu, cx| menu.open(position, items, window, cx));
        cx.notify();
    }

    /// Runs a header menu row for the column the menu was opened on.
    pub fn run_header_action(&mut self, action: GridMenuAction, cx: &mut Context<Self>) {
        // The chevron menu's anchor: the column filter popover opens under the header cell.
        let anchor = self.header.dropdown.map(|(_, _, anchor)| anchor);
        self.header.dropdown = None;
        let target = self.header.target;
        let actual = target.map(|(_, actual)| actual);
        match action {
            // `selectHeaderSort` / `applyContextSort`.
            GridMenuAction::SortLocal(direction) => {
                if let Some(col) = actual {
                    self.apply_sort(col, Some(direction), SortMode::Local, cx);
                }
            }
            // `applyContextSort` with mode `database` (`CM:215-228`): the owner re-runs the
            // statement sorted; the arrow stays on the column meanwhile.
            GridMenuAction::SortDatabase(direction) => {
                if let Some(col) = actual {
                    self.apply_sort(col, Some(direction), SortMode::Database, cx);
                    self.emit_database_sort(col, Some(direction), cx);
                }
            }
            GridMenuAction::ClearSort => {
                if let Some(col) = actual {
                    let mode = self.header.sort.mode;
                    self.apply_sort(col, None, mode, cx);
                    // Clear Sort clears both modes.
                    if mode == SortMode::Database {
                        self.emit_database_sort(col, None, cx);
                    }
                }
            }
            // `copyHeaderColumnOrSelected` (`DG:9756-9762`): several selected names go through the
            // copy dialog in Vue (parity-gaps "Copy column names dialog").
            GridMenuAction::CopyColumnName => {
                let names = self.selected_column_names();
                if names.len() > 1 {
                    self.in_window(cx, move |grid, window, cx| grid.open_copy_column_names_dialog(names, window, cx));
                } else if let Some(name) = actual.and_then(|col| self.data.result.columns.get(col).cloned()) {
                    copy_text(name, cx);
                }
            }
            // `openCopyAllColumnNamesDialog`: every result column (`columnNamesForCopy(..., "all")`).
            GridMenuAction::CopyColumnNames | GridMenuAction::CopyColumnNamesDialog => {
                let names = self.data.result.columns.clone();
                self.in_window(cx, move |grid, window, cx| grid.open_copy_column_names_dialog(names, window, cx));
            }
            GridMenuAction::FreezeToColumn => {
                if let Some((display, _)) = target {
                    Rc::make_mut(&mut self.data).columns.freeze_to(display);
                    self.after_freeze(false, cx);
                }
            }
            GridMenuAction::FreezeSelected => {
                let selected: Vec<usize> = self.selection.borrow().selected_columns().iter().copied().collect();
                Rc::make_mut(&mut self.data).columns.freeze_selected(&selected);
                self.after_freeze(true, cx);
            }
            GridMenuAction::Unfreeze => {
                Rc::make_mut(&mut self.data).columns.unfreeze();
                self.after_freeze(true, cx);
            }
            GridMenuAction::ClearSelection => {
                self.update_selection(cx, |sel| sel.clear_cell_selection());
            }
            // The context menu's Refresh runs the toolbar's (`onToolbarRefresh`, `DG:11460-11467`).
            GridMenuAction::Refresh => self.refresh(cx),
            // `setSelectionNull` (`DG:8058-8061`).
            GridMenuAction::SetNull => self.set_selection_null(cx),
            // The Export submenu (`exportSubmenu`, `DG:11253-11295`): P2.6 Task 9.
            GridMenuAction::Export(key) => self.request_export(key, cx),
            // The column filter popover (`DataGridColumnFilterPopover`, P2.6 Task 8): local values, or
            // the Database value filter.
            GridMenuAction::LocalFilter | GridMenuAction::ServerFilter => {
                if let (Some(col), Some(anchor)) = (actual, anchor) {
                    let server = action == GridMenuAction::ServerFilter;
                    self.in_window(cx, move |grid, window, cx| grid.open_local_filter(col, server, anchor, window, cx));
                }
            }
            // The cell Filter submenu (`applyContextFilter`, `clearContextFilter`).
            GridMenuAction::FilterBy(mode) => self.apply_context_filter(mode, cx),
            GridMenuAction::ClearFilter => self.clear_all_filters(cx),
            // Column Details (Task 9): the read-only panel on the column.
            GridMenuAction::ColumnDetails => {
                if let Some(col) = actual {
                    self.open_column_details(col, cx);
                }
            }
            // The row, copy and Add Row menu rows (P2.6 Task 7); the rest is disabled until its plan
            // (`gate_later_plans`).
            other => {
                self.run_row_action(other, cx);
            }
        }
        cx.notify();
    }

    /// After a freeze change: `setFrozenColumnCount` saves the count (`saveDataGridColumnFrozenCount`),
    /// an order change saves the layout, and the menu action runs `clearCellSelection()`.
    fn after_freeze(&mut self, order_changed: bool, cx: &mut Context<Self>) {
        if order_changed {
            self.save_layout(cx);
        }
        if let Some(scope) = self.meta.layout_scope.clone() {
            layout_store::save_frozen(&scope, self.data.columns.frozen(), cx);
        }
        self.selection.borrow_mut().clear_cell_selection();
        self.push_data(cx);
    }

    /// `persistColumnLayoutImmediately` for the layout scope.
    fn save_layout(&mut self, cx: &mut Context<Self>) {
        let Some(scope) = self.meta.layout_scope.clone() else { return };
        let keys = column_order_keys(&self.data.result.columns, &self.data.result.columns);
        let layout = self.data.columns.layout(&keys);
        layout_store::save(&scope, &layout, cx);
    }

    /// A header drag dropped display column `from` at `to` (`stopColumnHeaderDrag`).
    pub(crate) fn move_display_column(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        let count = self.data.columns.visible().len();
        if from < count && to < count && from != to {
            Rc::make_mut(&mut self.data).columns.move_visible(from, to);
            self.save_layout(cx);
        }
        // Always: gpui-component already moved its own copy of the columns.
        self.push_data(cx);
        cx.notify();
    }

    /// `onResizeStart` (`UR:140-185`): a press on the resize handle.
    pub(crate) fn begin_resize(&mut self, actual: usize, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.header.dropdown = None;
        self.header.resize =
            Some(ResizeDrag { actual, start_x: position.x, start_width: self.data.columns.width(actual) });
        self.push_data(cx);
        cx.notify();
    }

    /// `applyPendingWidth`: `resizeDataGridColumnWidth(startWidth, clientX - startX)`, once per
    /// frame (the move only records the width; the table applies it when it next paints).
    fn resize_to(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(drag) = self.header.resize else { return };
        // Widths are design px (R1): the window delta over the UI scale.
        let width = resize_width(drag.start_width, f32::from(position.x - drag.start_x) / rem_scale(cx));
        if self.header.pending_width != Some(width) {
            self.header.pending_width = Some(width);
            cx.notify();
        }
    }

    /// Applies the width the last mouse move recorded: one model rebuild per frame, however many
    /// moves came in (`UR:151-160`).
    fn apply_pending_width(&mut self, cx: &mut Context<Self>) {
        let (Some(width), Some(drag)) = (self.header.pending_width.take(), self.header.resize) else { return };
        if width != self.data.columns.width(drag.actual) {
            Rc::make_mut(&mut self.data).columns.set_width(drag.actual, width, false);
            self.push_data(cx);
        }
    }

    /// The mouse up: the last width, `markColumnUserSized`, `persistColumnWidths`.
    fn finish_resize(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(drag) = self.header.resize.take() else { return };
        self.header.pending_width = None;
        let width = resize_width(drag.start_width, f32::from(position.x - drag.start_x) / rem_scale(cx));

        Rc::make_mut(&mut self.data).columns.set_width(drag.actual, width, true);
        let (structure, measurement) = (self.structure.clone(), self.measurement.clone());
        let data = self.data.clone();
        self.save_cached_widths(&data, &structure, &measurement, cx);
        self.push_data(cx);
        cx.notify();
    }

    /// `autoFitColumn` (`UR:187-205`): a double click on the resize handle.
    pub(crate) fn auto_fit_column(&mut self, display: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(actual) = self.data.columns.visible().get(display).copied() else { return };
        let Some(name) = self.data.result.columns.get(actual).cloned().filter(|name| !name.is_empty()) else { return };
        let settings = &self.data.settings;
        let p = preset(&settings.density, settings.compact_header_actions);
        let font = semibold(grid_cell_font(settings, cx));
        let size = settings.font_size;
        let rows = &self.data.result.rows;
        let values: Vec<serde_json::Value> =
            sample_rows(rows.len(), p.sample_rows).filter_map(|row| rows.value(row, actual)).collect();
        let index_icon = self.data.index_icon.get(actual).copied().unwrap_or(false);
        let width = auto_fit_width(&name, values.iter(), &p, index_icon, &|text| {
            measure_text(window, text, font.clone(), size)
        });
        Rc::make_mut(&mut self.data).columns.set_width(actual, width, true);
        let (structure, measurement) = (self.structure.clone(), self.measurement.clone());
        let data = self.data.clone();
        self.save_cached_widths(&data, &structure, &measurement, cx);
        self.push_data(cx);
        cx.notify();
    }

    /// The header context menu, the open dropdown, and the window listeners of a resize (Vue's
    /// document `mousemove` / `mouseup`).
    fn render_header_overlays(&mut self, cx: &mut Context<Self>) -> Vec<gpui_kit::AnyElement> {
        let mut out = vec![self.header.menu.clone().into_any_element()];
        if let Some((_, kind, anchor)) = self.header.dropdown {
            let entries = self.header_dropdown_entries();
            let theme = DbxTheme::get(cx);
            out.push(render_dropdown(kind, anchor, &entries, cx.weak_entity(), &theme, cx));
        }
        if self.header.resize.is_some() {
            let grid = cx.weak_entity();
            out.push(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        let on_move = grid.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble {
                                let _ = on_move.update(cx, |this, cx| {
                                    if event.pressed_button == Some(MouseButton::Left) {
                                        this.resize_to(event.position, cx);
                                    } else {
                                        this.finish_resize(event.position, cx);
                                    }
                                });
                            }
                        });
                        let on_up = grid.clone();
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                                let _ = on_up.update(cx, |this, cx| this.finish_resize(event.position, cx));
                            }
                        });
                    },
                )
                .absolute()
                .size_0()
                .into_any_element(),
            );
        }
        out
    }
}

impl Render for DataGrid {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.unmeasured {
            let result = self.data.result.clone();
            self.rebuild(result, Some(window), cx);
        }
        self.apply_pending_width(cx);
        if std::mem::take(&mut self.edit.refocus) && self.edit.editing.is_none() {
            // A commit or cancel without a window hands the focus back here (`gridRef.focus()`).
            window.focus(&self.focus, cx);
        }
        let toolbar = self.render_toolbar(window, cx);
        let theme = DbxTheme::get(cx);
        let workbench = self.render_text_filter_workbench(window, &theme, cx);
        div()
            .id("data-grid")
            .debug_selector(|| "data-grid".into())
            .key_context("DataGrid")
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(theme.background)
            .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, window, cx| {
                if this.edit.editing.is_some() {
                    // The overlay keeps its own presses (`@mousedown.stop`, `DG:12640`); a press
                    // anywhere else commits first (`prepareDataCellMouseDown`, the blur commit).
                    if this.edit.bounds.contains(event.position) {
                        return;
                    }
                    this.commit_editor(None, cx);
                }
                window.focus(&this.focus, cx);
                // Keeps the inner table from taking focus on the same click (div.rs:2827-2838).
                window.prevent_default();
            }))
            .on_key_down(cx.listener(Self::on_key_down))
            // A release over the grid before the window listeners below are painted.
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _, cx| this.finish_drag(Some(event.position), cx)),
            )
            .on_action(cx.listener(|this, _: &super::toolbar::RefreshGrid, _, cx| this.refresh(cx)))
            .flex()
            .flex_col()
            .children(toolbar)
            // The text filter workbench (`DG:11742`, `dataGridFilterEditorView = "text"`).
            .children(workbench)
            .child(self.render_content_area(window, &theme, cx))
            // The save error card (`DG:13309`, P2.6 Task 6), above the status bar.
            .children(self.render_save_error(&theme, cx))
            // The status bar (Task 8, `footer.rs`).
            .child(self.render_footer(window, cx))
            // The SQL preview of the pending changes (`DG:13522`, P2.6 Task 6).
            .children(self.render_sql_preview(&theme, cx))
            .when(self.drag.is_some(), |this| {
                // Vue's document `mousemove` / `mouseup` listeners: window-wide while a press is
                // held, so a drag past the grid's edge keeps extending and autoscrolling.
                let grid = cx.weak_entity();
                this.child(
                    canvas(
                        |_, _, _| {},
                        move |_, _, window, _| {
                            let on_move = grid.clone();
                            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                                if phase == DispatchPhase::Bubble {
                                    let _ = on_move.update(cx, |this, cx| {
                                        this.drag_move(event.position, event.pressed_button, cx)
                                    });
                                }
                            });
                            let on_up = grid.clone();
                            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                                if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                                    let _ = on_up.update(cx, |this, cx| this.finish_drag(Some(event.position), cx));
                                }
                            });
                        },
                    )
                    .absolute()
                    .size_0(),
                )
            })
            // The header context menu, dropdown and resize listeners (Task 5).
            .children(self.render_header_overlays(cx))
            // The filter builder and the column filter popover (P2.6 Task 8).
            .children(self.render_filter_overlays(window, &theme, cx))
            // Last, so it runs after the table's rows (B2).
            .children(self.render_editor_keeper(cx))
    }
}

impl DataGrid {
    /// Keeps the open editor in the frame while its cell is not drawn (its row or column scrolled
    /// out of view), as Vue keeps the canvas editor overlay mounted off screen (`DG:6943-6957`).
    /// Without it the editor's focus node leaves the frame, GPUI blurs it and the blur commits.
    /// The cell's editor marks `EditorBounds::drawn` in its prepaint; this element prepaints after
    /// the table, reads and resets the mark, and only when it is unset draws the same editor
    /// entity clipped to nothing, so one frame never holds two copies.
    fn render_editor_keeper(&self, cx: &mut Context<Self>) -> Option<gpui_kit::AnyElement> {
        let editor = self.edit.editing.as_ref()?.editor.clone();
        let bounds = self.edit.bounds.clone();
        let grid = cx.weak_entity();
        let element = canvas(
            move |area, window, cx| {
                if bounds.drawn.replace(false) {
                    return None;
                }
                // The cell's rects are stale: a press there commits like any other press
                // (`commitHiddenCanvasEditBeforeCellInteraction`, `DG:6937-6941`).
                bounds.clear();
                let mut kept = super::edit::editors::render_kept_cell_editor(&editor, Some(grid), cx);
                let space = gpui_kit::size(gpui_kit::AvailableSpace::MinContent, gpui_kit::AvailableSpace::MinContent);
                kept.prepaint_as_root(area.origin, space, window, cx);
                Some(kept)
            },
            |_, kept, window, cx| {
                if let Some(mut kept) = kept {
                    kept.paint(window, cx);
                }
            },
        )
        .absolute()
        .size_0()
        .into_any_element();
        Some(element)
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{px, size, TestAppContext, VisualTestContext};
    use serde_json::{json, Value};

    use super::*;
    use crate::grid::delegate::{over, CellAlign};
    use crate::grid::widths::{measure_text, row_number_width};
    use crate::grid::TypeKind;
    use crate::settings::editor::Platform;
    use crate::theme::grid_font;

    fn compact(value: Value) -> Arc<CompactResult> {
        let mut value = value;
        value["affected_rows"] = json!(0);
        value["execution_time_ms"] = json!(1);
        let result: dbx_core::db::QueryResult = serde_json::from_value(value).expect("result");
        Arc::new(CompactResult::from(result))
    }

    fn ints(rows: usize) -> Arc<CompactResult> {
        let rows: Vec<Value> = (0..rows).map(|i| json!([i, format!("name {i}")])).collect();
        compact(json!({ "columns": ["id", "name"], "column_types": ["integer", "text"], "rows": rows }))
    }

    /// B1: `exportSubmenu()` (`DG:11262`, `DG:11276`) and the footer list (`DG:7533`) offer
    /// "with SQL" only on query results; a data tab's page SQL never enables them.
    #[test]
    fn export_with_sql_only_on_results_with_sql() {
        assert!(GridContext::Results.export_with_sql("select 1"));
        assert!(!GridContext::Results.export_with_sql("  \n"));
        assert!(!GridContext::TableData.export_with_sql("SELECT * FROM t LIMIT 100"));
        assert!(!GridContext::TableData.export_with_sql(""));
    }

    struct Host(Entity<DataGrid>);

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    struct Mounted {
        grid: Entity<DataGrid>,
        cx: VisualTestContext,
    }

    impl Mounted {
        fn bounds(&mut self, selector: &str) -> gpui_kit::Bounds<gpui_kit::Pixels> {
            let owned = selector.to_string();
            self.cx.debug_bounds(Box::leak(owned.into_boxed_str())).unwrap_or_else(|| panic!("no element {selector}"))
        }

        fn delegate<R>(&mut self, f: impl FnOnce(&ResultGridDelegate, &DbxTheme) -> R) -> R {
            let grid = self.grid.clone();
            self.cx.update(|_, cx| {
                let theme = DbxTheme::get(cx);
                f(grid.read(cx).table().read(cx).delegate(), &theme)
            })
        }
    }

    fn mount(
        cx: &mut TestAppContext,
        source: GridSource,
        dark: bool,
        settings: Option<Value>,
        w: f32,
        h: f32,
    ) -> Mounted {
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            if let Some(settings) = &settings {
                cx.set_global(EditorSettingsView::from_stored(Some(settings), Platform::current()));
            }
        });
        let slot: Rc<std::cell::RefCell<Option<Entity<DataGrid>>>> = Rc::default();
        let out = slot.clone();
        let window = cx.add_window(move |window, cx| {
            crate::theme::apply_dark(dark, window, cx);
            let grid = cx.new(|cx| DataGrid::new(source, window, cx));
            *out.borrow_mut() = Some(grid.clone());
            let host = cx.new(|_| Host(grid));
            gpui_kit::component::Root::new(host, window, cx)
        });
        let grid = slot.borrow_mut().take().expect("grid");
        let cx = VisualTestContext::from_window(window.into(), cx);
        cx.simulate_resize(size(px(w), px(h)));
        cx.run_until_parked();
        Mounted { grid, cx }
    }

    fn mount_light(cx: &mut TestAppContext, result: Arc<CompactResult>) -> Mounted {
        mount(cx, GridSource::new(result), false, None, 1000., 600.)
    }

    #[gpui_kit::test]
    fn row_is_26_and_gutter_is_48(cx: &mut TestAppContext) {
        let mut m = mount_light(cx, ints(10));
        let gutter = m.bounds("grid-rownum-0");
        assert_eq!((gutter.size.width, gutter.size.height), (px(48.), px(26.)));
        let cell = m.bounds("grid-td-0-0");
        assert_eq!(cell.left() - gutter.left(), px(48.));
        assert_eq!(cell.size.height, px(26.));
        let next = m.bounds("grid-rownum-1");
        assert_eq!(next.top() - gutter.top(), px(26.));
    }

    #[gpui_kit::test]
    fn gutter_grows_for_large_offsets(cx: &mut TestAppContext) {
        let source =
            GridSource { page_offset: 9_999_900, page_size: 100, all_rows_loaded: false, ..GridSource::new(ints(10)) };
        let mut m = mount(cx, source, false, None, 1000., 600.);
        // `resolveDataGridMaxRowNumber`: page 100000 of 100 = 9,999,900 + 10 rows.
        let expected = m.cx.update(|window, cx| {
            row_number_width(9_999_910, 13., &|text| measure_text(window, text, grid_font(cx), 13.))
        });
        assert!(expected > 48.);
        assert_eq!(m.bounds("grid-rownum-0").size.width, px(expected));
        assert_eq!(m.cx.update(|_, cx| m.grid.read(cx).gutter_width()), expected);
    }

    #[gpui_kit::test]
    fn row_numbers_include_page_offset(cx: &mut TestAppContext) {
        let source =
            GridSource { page_offset: 200, page_size: 100, all_rows_loaded: false, ..GridSource::new(ints(5)) };
        let mut m = mount(cx, source, false, None, 1000., 600.);
        assert_eq!(m.delegate(|d, _| (d.row_number(0), d.row_number(4))), (201, 205));
    }

    #[gpui_kit::test]
    fn zebra_on_odd_rows(cx: &mut TestAppContext) {
        let mut m = mount_light(cx, ints(4));
        m.delegate(|d, _| {
            for theme in [DbxTheme::light(), DbxTheme::dark()] {
                assert_eq!(d.cell_paint(0, 0, &theme).fill, theme.background);
                assert_eq!(d.cell_paint(1, 0, &theme).fill, theme.grid.striped_row);
                assert_eq!(d.cell_paint(2, 1, &theme).fill, theme.background);
                assert_eq!(d.row_layer(3, &theme), theme.grid.striped_row);
                // The gutter keeps `rowNumberDefault` on every row.
                assert_eq!(d.gutter_paint(1, &theme).0, theme.grid.row_number);
            }
        });
    }

    #[gpui_kit::test]
    fn active_row_tint(cx: &mut TestAppContext) {
        let mut m = mount_light(cx, ints(4));
        let grid = m.grid.clone();
        m.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.update_marks(cx, |marks| marks.active_row = Some(1))));
        m.delegate(|d, theme| {
            // An active odd row is not striped (`CR:427`).
            assert_eq!(d.cell_paint(1, 0, theme).fill, theme.grid.active_row);
            assert_eq!(d.gutter_paint(1, theme).0, theme.grid.row_number_active);
            assert_eq!(d.cell_paint(0, 0, theme).fill, theme.background);
        });
    }

    #[gpui_kit::test]
    fn hover_fills_one_cell(cx: &mut TestAppContext) {
        let mut m = mount_light(cx, ints(4));
        // Read-only query results never hover (`cellCanHover: canEditCellItem`).
        m.delegate(|d, theme| assert_eq!(d.cell_paint(0, 0, theme).hover, None));
        let grid = m.grid.clone();
        m.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.update_marks(cx, |marks| marks.editable = true)));
        m.delegate(|d, theme| {
            let paint = d.cell_paint(0, 0, theme);
            assert_eq!(paint.hover, Some(over(theme.grid.cell_hover, theme.background)));
            // The fill itself is untouched: the hover is the cell's own hover style.
            assert_eq!(paint.fill, theme.background);
            assert_eq!(d.row_layer(0, theme), theme.background, "the row does not hover");
        });
    }

    #[gpui_kit::test]
    fn null_is_muted_italic(cx: &mut TestAppContext) {
        let result =
            compact(json!({ "columns": ["a", "b"], "column_types": ["integer", "integer"], "rows": [[null, 1]] }));
        let mut m = mount_light(cx, result);
        m.delegate(|d, theme| {
            let null = d.cell_paint(0, 0, theme);
            assert_eq!((null.text_color, null.italic), (theme.muted_foreground, true));
            let value = d.cell_paint(0, 1, theme);
            assert_eq!((value.text_color, value.italic), (theme.foreground, false));
            assert_eq!(d.cell_text_at(0, 0), "NULL");
        });
    }

    #[gpui_kit::test]
    fn numbers_right_aligned_12px_from_edge(cx: &mut TestAppContext) {
        let mut m = mount_light(cx, ints(3));
        assert_eq!(m.delegate(|d, theme| d.cell_paint(0, 0, theme).align), CellAlign::Right);
        let (cell, text) = (m.bounds("grid-td-0-0"), m.bounds("grid-td-text-0-0"));
        assert_eq!(text.right(), cell.right() - px(12.));
        // The text column is left-aligned, 12 px in.
        let (cell, text) = (m.bounds("grid-td-0-1"), m.bounds("grid-td-text-0-1"));
        assert_eq!(text.left(), cell.left() + px(12.));
    }

    #[gpui_kit::test]
    fn string_bigint_is_right_aligned(cx: &mut TestAppContext) {
        let result = compact(json!({ "columns": ["id"], "column_types": ["bigint"], "rows": [["9007199254740993"]] }));
        let mut m = mount_light(cx, result);
        m.delegate(|d, theme| {
            assert_eq!(d.cell_paint(0, 0, theme).align, CellAlign::Right);
            assert_eq!(d.cell_text_at(0, 0), "9007199254740993");
        });
    }

    #[gpui_kit::test]
    fn sqlite_untyped_numbers_left_aligned(cx: &mut TestAppContext) {
        // SQLite results carry no column types (as in Tauri), so nothing is numeric.
        let result = compact(json!({ "columns": ["n"], "rows": [[1], [2]] }));
        let mut m = mount_light(cx, result);
        m.delegate(|d, theme| assert_eq!(d.cell_paint(0, 0, theme).align, CellAlign::Left));
    }

    #[gpui_kit::test]
    fn colorize_off_by_default_on_paints_type_colours(cx: &mut TestAppContext) {
        let mut off = mount_light(cx, ints(2));
        off.delegate(|d, theme| assert_eq!(d.cell_paint(0, 0, theme).text_color, theme.foreground));
    }

    #[gpui_kit::test]
    fn colorize_on_paints_type_colours(cx: &mut TestAppContext) {
        let settings = json!({ "colorizeDataGridCellTypes": true });
        let mut on = mount(cx, GridSource::new(ints(2)), false, Some(settings), 1000., 600.);
        on.delegate(|d, theme| {
            assert_eq!(
                d.cell_paint(0, 0, theme).text_color,
                theme.grid.type_color(TypeKind::Integer, theme.foreground)
            );
            assert_eq!(d.cell_paint(0, 1, theme).text_color, theme.grid.type_color(TypeKind::String, theme.foreground));
        });
    }

    #[gpui_kit::test]
    fn ellipsis_cuts_left_for_right_aligned(cx: &mut TestAppContext) {
        let long = "9".repeat(400);
        let result = compact(json!({ "columns": ["n"], "column_types": ["numeric"], "rows": [[long]] }));
        let mut m = mount_light(cx, result);
        assert_eq!(m.delegate(|d, theme| d.cell_paint(0, 0, theme).align), CellAlign::Right);
        let (cell, text) = (m.bounds("grid-td-0-0"), m.bounds("grid-td-text-0-0"));
        // Fitted into `colWidth - 24` and still anchored at the right edge (`CR:192-196`).
        assert!(text.size.width <= cell.size.width - px(24.), "{text:?} in {cell:?}");
        assert_eq!(text.right(), cell.right() - px(12.));
    }

    #[gpui_kit::test]
    fn boolean_checkbox_mode(cx: &mut TestAppContext) {
        let result =
            compact(json!({ "columns": ["flag"], "column_types": ["boolean"], "rows": [[true], [false], [null]] }));
        let settings = json!({ "dataGridBooleanDisplayMode": "checkbox" });
        let mut m = mount(cx, GridSource::new(result.clone()), false, Some(settings), 1000., 600.);
        m.delegate(|d, theme| {
            assert_eq!(d.cell_paint(0, 0, theme).checkbox, Some(true));
            assert_eq!(d.cell_paint(1, 0, theme).checkbox, Some(false));
            let null = d.cell_paint(2, 0, theme);
            assert_eq!((null.checkbox, null.align), (None, CellAlign::Center));
        });
        let (cell, check) = (m.bounds("grid-td-0-0"), m.bounds("grid-checkbox"));
        assert_eq!((check.size.width, check.size.height), (px(13.), px(13.)));
        assert!((check.center().x - cell.center().x).abs() <= px(1.));
    }

    #[gpui_kit::test]
    fn boolean_dropdown_mode_shows_text(cx: &mut TestAppContext) {
        let result = compact(json!({ "columns": ["flag"], "column_types": ["boolean"], "rows": [[true]] }));
        let mut m = mount_light(cx, result);
        m.delegate(|d, theme| {
            assert_eq!(d.cell_paint(0, 0, theme).checkbox, None);
            assert_eq!(d.cell_text_at(0, 0), "true");
        });
    }

    #[gpui_kit::test]
    fn crosshair_fills_row_and_column(cx: &mut TestAppContext) {
        let settings = json!({ "dataGridCrosshairHighlight": true });
        let mut m = mount(cx, GridSource::new(ints(4)), false, Some(settings), 1000., 600.);
        let grid = m.grid.clone();
        let target = CrosshairTarget { row: 1, display_col: 1, row_axis: true, col_axis: true };
        m.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.update_marks(cx, |marks| marks.crosshair = Some(target))));
        m.delegate(|d, theme| {
            let row = over(theme.grid.crosshair_row, theme.grid.striped_row);
            assert_eq!(d.cell_paint(1, 0, theme).fill, row);
            assert_eq!(d.cell_paint(0, 1, theme).fill, over(theme.grid.crosshair_col, theme.background));
            assert_eq!(d.cell_paint(1, 1, theme).fill, over(theme.grid.crosshair_col, row));
            assert_eq!(d.cell_paint(0, 0, theme).fill, theme.background);
            // The row fill starts after the gutter.
            assert_eq!(d.gutter_paint(1, theme).0, theme.grid.row_number);
        });
    }

    #[gpui_kit::test]
    fn crosshair_off_by_default(cx: &mut TestAppContext) {
        let mut m = mount_light(cx, ints(4));
        let grid = m.grid.clone();
        let target = CrosshairTarget { row: 1, display_col: 1, row_axis: true, col_axis: true };
        m.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.update_marks(cx, |marks| marks.crosshair = Some(target))));
        m.delegate(|d, theme| assert_eq!(d.cell_paint(0, 1, theme).fill, theme.background));
    }

    #[gpui_kit::test]
    fn font_follows_table_font_size(cx: &mut TestAppContext) {
        let mut m13 = mount_light(cx, ints(2));
        let h13 = m13.bounds("grid-td-text-0-1").size.height;
        let settings = json!({ "tableFontSize": 15 });
        let mut m15 = mount(cx, GridSource::new(ints(2)), false, Some(settings), 1000., 600.);
        assert_eq!(m15.cx.update(|_, cx| m15.grid.read(cx).settings().font_size), 15.);
        let h15 = m15.bounds("grid-td-text-0-1").size.height;
        assert!(h15 > h13, "15 px text {h15:?} vs 13 px {h13:?}");
        assert_eq!(m15.bounds("grid-rownum-0").size.height, px(26.), "the row height stays 26");
    }

    #[gpui_kit::test]
    fn grid_does_not_clone_rows(cx: &mut TestAppContext) {
        let result = ints(500);
        assert_eq!(Arc::strong_count(&result), 1);
        let mut m = mount_light(cx, result.clone());
        m.cx.run_until_parked();
        assert_eq!(Arc::strong_count(&result), 2, "one grid holds the one result");
        assert!(m.cx.update(|_, cx| Arc::ptr_eq(m.grid.read(cx).result(), &result)));
    }

    #[gpui_kit::test]
    fn render_only_visible_cells(cx: &mut TestAppContext) {
        let session_dir = tempfile::tempdir().expect("temp data dir");
        let db_dir = tempfile::tempdir().expect("temp sqlite dir");
        let session =
            crate::core_session::CoreSession::open_sqlite(session_dir.path(), &db_dir.path().join("w.sqlite"))
                .expect("open sqlite");
        let result =
            futures::executor::block_on(session.execute(crate::core_session::WIDE_FIXTURE_SQL, 10_000)).expect("query");
        let result = Arc::new(CompactResult::from((*result).clone()));
        assert_eq!((result.rows.len(), result.columns.len()), (10_000, 20));
        let (w, h) = (800., 600.);
        let mut m = mount(cx, GridSource::new(result), false, None, w, h);
        let grid = m.grid.clone();
        // Count one fresh frame.
        m.cx.update(|_, cx| {
            grid.update(cx, |grid, cx| {
                grid.table().update(cx, |table, cx| {
                    table.delegate_mut().rendered_cells = 0;
                    cx.notify();
                })
            })
        });
        m.cx.run_until_parked();
        let rendered = m.delegate(|d, _| d.rendered_cells);
        let visible_rows = (h / 26.).ceil() as usize + 1;
        let visible_cols = ((w / 60.).ceil() as usize + 1).min(21);
        assert!(rendered > 0, "a frame was drawn");
        assert!(
            rendered < visible_rows * visible_cols * 2,
            "{rendered} cells for a {visible_rows}x{visible_cols} view"
        );
    }

    #[gpui_kit::test]
    fn set_source_keeps_widths_and_scrolls_to_top(cx: &mut TestAppContext) {
        let mut m = mount_light(cx, ints(200));
        let grid = m.grid.clone();
        let before = m.cx.update(|_, cx| grid.read(cx).columns().clone());
        let next = ints(200);
        m.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.set_source(GridSource::new(next.clone()), cx)));
        m.cx.run_until_parked();
        let after = m.cx.update(|_, cx| grid.read(cx).columns().clone());
        assert_eq!(before.visible(), after.visible());
        assert!(m.cx.update(|_, cx| Arc::ptr_eq(grid.read(cx).result(), &next)));
        assert_eq!(Arc::strong_count(&next), 2);
    }

    #[gpui_kit::test]
    fn grid_root_owns_focus(cx: &mut TestAppContext) {
        let mut m = mount_light(cx, ints(4));
        let cell = m.bounds("grid-td-1-1");
        m.cx.simulate_click(cell.center(), gpui_kit::Modifiers::none());
        m.cx.run_until_parked();
        let grid = m.grid.clone();
        let focused = m.cx.update(|window, cx| grid.read(cx).focus_handle(cx).is_focused(window));
        assert!(focused, "the DataGrid root takes the focus");
        let table_focused = m.cx.update(|window, cx| {
            let table = grid.read(cx).table().clone();
            table.read(cx).focus_handle(cx).is_focused(window)
        });
        assert!(!table_focused, "the inner table never does");
    }

    // ------------------------------------------------------------------ selection (Task 4)

    fn mods(shift: bool, cmd: bool) -> gpui_kit::Modifiers {
        gpui_kit::Modifiers { shift, platform: cmd, ..Default::default() }
    }

    impl Mounted {
        /// Press and release on the element `selector` (one frame between, as a real click).
        fn click(&mut self, selector: &str, modifiers: gpui_kit::Modifiers) {
            let at = self.bounds(selector).center();
            self.cx.simulate_mouse_down(at, MouseButton::Left, modifiers);
            self.cx.run_until_parked();
            self.cx.simulate_mouse_up(at, MouseButton::Left, modifiers);
            self.cx.run_until_parked();
        }

        fn selection(&mut self) -> GridSelection {
            let grid = self.grid.clone();
            self.cx.update(|_, cx| grid.read(cx).selection().clone())
        }

        fn scroll_top(&mut self) -> f32 {
            let grid = self.grid.clone();
            self.cx.update(|_, cx| {
                let table = grid.read(cx).table().read(cx);
                -f32::from(table.vertical_scroll_handle.0.borrow().base_handle.offset().y)
            })
        }

        fn viewport_height(&mut self) -> f32 {
            let grid = self.grid.clone();
            self.cx.update(|_, cx| {
                let table = grid.read(cx).table().read(cx);
                f32::from(table.vertical_scroll_handle.0.borrow().base_handle.bounds().size.height)
            })
        }

        fn summary(&mut self) -> Option<SummaryText> {
            let grid = self.grid.clone();
            self.cx.update(|_, cx| grid.read(cx).selection_summary(cx))
        }

        /// Asserts the box painted at `selector`'s bounds shows every edge of its border: each
        /// edge lies inside the content masks it is painted with (gpui splits a bordered quad into
        /// one quad per edge, each masked to that edge) and no quad painted after it covers it.
        fn assert_box_edges_visible(&mut self, selector: &str) {
            use gpui_kit::{Bounds, Quad, ScaledPixels};
            let rect = |x: f32, y: f32, w: f32, h: f32| -> Bounds<ScaledPixels> {
                Bounds::new(gpui_kit::point(ScaledPixels(x), ScaledPixels(y)), size(ScaledPixels(w), ScaledPixels(h)))
            };
            let area = |r: Bounds<ScaledPixels>| r.size.width.0.max(0.) * r.size.height.0.max(0.);
            // The edge bands of `q` (or all of it, when it has a fill).
            let bands = |q: &Quad| -> Vec<(&'static str, Bounds<ScaledPixels>)> {
                let (b, w) = (q.bounds, q.border_widths);
                let (l, t, r, bt) = (b.left().0, b.top().0, b.right().0, b.bottom().0);
                [
                    ("top", rect(l, t, r - l, w.top.0)),
                    ("bottom", rect(l, bt - w.bottom.0, r - l, w.bottom.0)),
                    ("left", rect(l, t, w.left.0, bt - t)),
                    ("right", rect(r - w.right.0, t, w.right.0, bt - t)),
                ]
                .into_iter()
                .filter(|(_, band)| area(*band) > 0.)
                .collect()
            };
            let painted = |q: &Quad| -> Vec<Bounds<ScaledPixels>> {
                let regions = if !q.background.is_transparent() {
                    vec![q.bounds]
                } else if !q.border_color.is_transparent() {
                    bands(q).into_iter().map(|(_, band)| band).collect()
                } else {
                    Vec::new()
                };
                regions.into_iter().map(|r| r.intersect(&q.content_mask.bounds)).filter(|r| area(*r) > 0.).collect()
            };

            let scale = self.cx.update(|window, _| window.scale_factor());
            let target = self.bounds(selector).scale(scale);
            let quads = self.cx.update(|window, _| window.painted_quads());
            // The box is the primary-coloured quad: the cell's line layer can share its bounds.
            let primary = self.delegate(|_, theme| gpui_kit::Hsla::from(theme.primary));
            let boxes: Vec<&Quad> = quads.iter().filter(|q| q.bounds == target && q.border_color == primary).collect();
            assert!(!boxes.is_empty(), "no primary box painted at {selector}");
            let is_piece = |q: &Quad| q.bounds == target && q.border_color == boxes[0].border_color;
            for (name, band) in bands(boxes[0]) {
                let shown: f32 = boxes.iter().map(|q| area(band.intersect(&q.content_mask.bounds))).sum();
                assert!(
                    shown >= area(band) - 0.01,
                    "{selector}: {name} edge {band:?} clipped ({shown} of {})",
                    area(band)
                );
                // The pieces that paint this band get their own draw orders; anything after the
                // first of them that is not the box itself must stay off the band.
                let order =
                    boxes.iter().filter(|q| area(band.intersect(&q.content_mask.bounds)) > 0.).map(|q| q.order).min();
                for later in quads.iter().filter(|q| Some(q.order) > order && !is_piece(q)) {
                    for region in painted(later) {
                        assert!(
                            !region.intersects(&band),
                            "{selector}: {name} edge {band:?} painted over by {region:?}"
                        );
                    }
                }
            }
        }
    }

    /// FB13: a selected cell's box shows all four edges. The cell used to paint its own row and
    /// column lines after its children, and to clip children inside them, so the box's bottom edge
    /// on the row line (`CR:626-645`) vanished. Covers a middle row, the last row, the hovered cell
    /// (the mouse stays on it) and a range frame's bottom and right edges.
    #[gpui_kit::test]
    fn selected_cell_box_shows_every_edge(cx: &mut TestAppContext) {
        let mut m = mount_light(cx, ints(10));
        m.click("grid-td-2-1", mods(false, false));
        m.assert_box_edges_visible("grid-td-border-2-1");
        m.click("grid-td-9-0", mods(false, false));
        m.assert_box_edges_visible("grid-td-border-9-0");
        // The cell lines are still painted, under the box.
        let (cell, lines) = (m.bounds("grid-td-3-1"), m.bounds("grid-td-lines-3-1"));
        assert_eq!(cell, lines);

        m.click("grid-td-1-0", mods(false, false));
        m.click("grid-td-3-1", mods(true, false));
        m.delegate(|d, theme| {
            assert_eq!(
                d.cell_paint(3, 1, theme).border,
                CellBorder::Frame { top: false, right: true, bottom: true, left: false }
            );
        });
        m.assert_box_edges_visible("grid-td-frame-3-1");
        m.assert_box_edges_visible("grid-td-frame-1-0");
    }

    #[gpui_kit::test]
    fn click_shift_cmd_select_paint(cx: &mut TestAppContext) {
        let mut m = mount_light(cx, ints(10));
        m.click("grid-td-1-1", mods(false, false));
        let sel = m.selection();
        assert_eq!(sel.range().map(|r| (r.start, r.end)), Some((CellPos::new(1, 1), CellPos::new(1, 1))));
        assert!(!sel.is_dragging(), "the mouse up ends the press");
        m.delegate(|d, theme| {
            let paint = d.cell_paint(1, 1, theme);
            // `isRowActive` (`DG:5511-5520`): the selected cell's row is the active row, and the
            // selected cell fill goes over it (`CR:533-535`).
            assert_eq!(d.row_layer(1, theme), theme.grid.active_row);
            assert_eq!(d.gutter_paint(1, theme).0, theme.grid.row_number_active);
            assert_eq!(paint.fill, over(theme.grid.cell_selected_single, theme.grid.active_row));
            assert_eq!(paint.border, CellBorder::Single);
            assert_eq!(d.cell_paint(1, 0, theme).border, CellBorder::None);
        });
        // The 1 px box covers the row line and stops left of the column line (`CR:626-645`).
        let (cell, border) = (m.bounds("grid-td-1-1"), m.bounds("grid-td-border-1-1"));
        assert_eq!((border.left(), border.top()), (cell.left(), cell.top()));
        assert_eq!(border.size.height, px(26.));
        assert_eq!(border.size.width, cell.size.width - px(1.));

        // Shift extends from the anchor: a 3×2 range, one outer frame, no inner borders.
        m.click("grid-td-3-0", mods(true, false));
        m.delegate(|d, theme| {
            for row in 1..=3 {
                for col in 0..=1 {
                    let paint = d.cell_paint(row, col, theme);
                    assert_ne!(paint.border, CellBorder::Single, "({row}, {col})");
                    assert_eq!(paint.fill, over(theme.grid.cell_selected_single, d.row_layer(row, theme)));
                }
            }
            assert_eq!(
                d.cell_paint(1, 0, theme).border,
                CellBorder::Frame { top: true, right: false, bottom: false, left: true }
            );
            assert_eq!(
                d.cell_paint(2, 1, theme).border,
                CellBorder::Frame { top: false, right: true, bottom: false, left: false }
            );
            // The range rows are active, which wins over the coverage fill (`CR:447-462`).
            assert_eq!(d.gutter_paint(2, theme).0, theme.grid.row_number_active);
            assert_eq!(d.gutter_paint(0, theme).0, theme.grid.row_number);
        });
        // `strokeRect(left + 1, top + 1, ...)` at 1.5 px: the edge starts 0.25 px in. gpui snaps
        // authored lengths to device pixels (`taffy.rs` `round_to_device_pixel`), so at the test
        // window's scale 1 the 0.25 px inset snaps to 0: assert it is within one snap of the edge.
        let (cell, frame) = (m.bounds("grid-td-1-0"), m.bounds("grid-td-frame-1-0"));
        assert!(frame.left() >= cell.left() && frame.left() <= cell.left() + px(0.25), "{frame:?} in {cell:?}");
        assert!(frame.top() >= cell.top() && frame.top() <= cell.top() + px(0.25), "{frame:?} in {cell:?}");
        assert_eq!(frame.right(), cell.right(), "a side that is not an edge runs to the cell edge");

        // Cmd toggles one discrete cell: every selected cell gets its own 1 px box.
        m.click("grid-td-0-0", mods(false, true));
        let sel = m.selection();
        assert_eq!(sel.discrete_cells().len(), 7);
        m.delegate(|d, theme| {
            assert_eq!(d.cell_paint(0, 0, theme).border, CellBorder::Single);
            assert_eq!(d.cell_paint(2, 1, theme).border, CellBorder::Single);
            assert_eq!(d.gutter_paint(2, theme).0, theme.grid.row_number, "a discrete selection has no frame");
        });
    }

    #[gpui_kit::test]
    fn row_number_click_selects_row_with_3px_bar(cx: &mut TestAppContext) {
        let mut m = mount_light(cx, ints(10));
        m.click("grid-rownum-2", mods(false, false));
        assert_eq!(m.selection().selected_rows().iter().copied().collect::<Vec<_>>(), vec![2]);
        m.delegate(|d, theme| {
            let (fill, bar, text) = d.gutter_paint(2, theme);
            assert_eq!((fill, bar, text), (theme.grid.row_number_selected, true, theme.foreground));
            // `rowCellsUseSelectionVisual`: the row's cells use the row-selection fill.
            assert_eq!(d.row_layer(2, theme), theme.grid.cell_selected);
            assert_eq!(d.cell_paint(2, 1, theme).border, CellBorder::None);
        });
        // Shift gives a range from the last clicked row; Cmd toggles one.
        m.click("grid-rownum-4", mods(true, false));
        assert_eq!(m.selection().selected_rows().iter().copied().collect::<Vec<_>>(), vec![2, 3, 4]);
        m.click("grid-rownum-3", mods(false, true));
        assert_eq!(m.selection().selected_rows().iter().copied().collect::<Vec<_>>(), vec![2, 4]);
        assert!(m.summary().is_none(), "the summary needs a cell selection");
    }

    #[gpui_kit::test]
    fn header_click_selects_column(cx: &mut TestAppContext) {
        let mut m = mount_light(cx, ints(5));
        m.click("grid-th-name-1", mods(false, false));
        let sel = m.selection();
        assert_eq!(sel.selected_columns().iter().copied().collect::<Vec<_>>(), vec![1]);
        assert!((0..5).all(|row| sel.contains(CellPos::new(row, 1))));
        assert!(!sel.contains(CellPos::new(0, 0)));
        m.delegate(|d, theme| {
            assert_eq!(
                d.cell_paint(0, 1, theme).border,
                CellBorder::Frame { top: true, right: true, bottom: false, left: true }
            );
            assert_eq!(
                d.cell_paint(4, 1, theme).border,
                CellBorder::Frame { top: false, right: true, bottom: true, left: true }
            );
            // Whole columns are not active rows, so the gutter shows the coverage fill.
            assert_eq!(d.gutter_paint(2, theme).0, theme.grid.cell_selected);
            assert_eq!(d.row_layer(1, theme), theme.grid.striped_row);
        });
        // Shift ranges from the last clicked column.
        // A header cell's centre can sit on an action button; click the name text.
        m.click("grid-th-name-0", mods(true, false));
        assert_eq!(m.selection().selected_columns().iter().copied().collect::<Vec<_>>(), vec![0, 1]);
        let summary = m.summary().expect("a column selection is a cell selection");
        assert_eq!((summary.summary.cells, summary.summary.numeric, summary.sum.as_str()), (10, 5, "10"));
    }

    #[gpui_kit::test]
    fn hash_selects_all(cx: &mut TestAppContext) {
        let mut m = mount_light(cx, ints(7));
        m.click("grid-th-rownum", mods(false, false));
        let sel = m.selection();
        assert!(sel.is_selecting_all());
        assert_eq!(sel.range().map(|r| (r.start, r.end)), Some((CellPos::new(0, 0), CellPos::new(6, 1))));
        assert!(sel.discrete_cells().is_empty(), "one range, no cell list");
    }

    #[gpui_kit::test]
    fn arrow_keys_scroll_into_view(cx: &mut TestAppContext) {
        let mut m = mount_light(cx, ints(200));
        m.click("grid-td-0-0", mods(false, false));
        for _ in 0..30 {
            m.cx.simulate_keystrokes("down");
        }
        m.cx.run_until_parked();
        assert_eq!(m.selection().active(), Some(CellPos::new(30, 0)));
        let viewport = m.viewport_height();
        // `dataGridRowScrollTop(..., "nearest")`: the row's bottom meets the viewport's bottom.
        assert_eq!(m.scroll_top(), 31. * 26. - viewport);
        m.cx.simulate_keystrokes("shift-right");
        let range = m.selection().range().expect("range");
        assert_eq!((range.start, range.end), (CellPos::new(30, 0), CellPos::new(30, 1)));
        // PageDown moves one viewport of rows and scrolls by the same amount.
        let before = m.scroll_top();
        m.cx.simulate_keystrokes("pagedown");
        m.cx.run_until_parked();
        let page = (viewport / 26.).floor() as usize;
        assert_eq!(m.selection().active(), Some(CellPos::new(30 + page, 0)));
        assert_eq!(m.scroll_top(), before + page as f32 * 26.);
        m.cx.simulate_keystrokes("cmd-end");
        m.cx.run_until_parked();
        assert_eq!(m.selection().active(), Some(CellPos::new(199, 1)));
        assert_eq!(m.scroll_top(), 200. * 26. - viewport);
        m.cx.simulate_keystrokes("cmd-home");
        m.cx.run_until_parked();
        assert_eq!((m.selection().active(), m.scroll_top()), (Some(CellPos::new(0, 0)), 0.));
        m.cx.simulate_keystrokes("end");
        assert_eq!(m.selection().active(), Some(CellPos::new(0, 1)));
    }

    #[gpui_kit::test]
    fn mod_c_writes_clipboard(cx: &mut TestAppContext) {
        let mut m = mount_light(cx, ints(4));
        m.click("grid-td-1-1", mods(false, false));
        m.cx.simulate_keystrokes("cmd-c");
        m.cx.run_until_parked();
        let text = m.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        // `smart` with one cell is `raw`.
        assert_eq!(text.as_deref(), Some("name 1"));
        // Two rows: `tsv`.
        m.click("grid-td-2-1", mods(true, false));
        m.cx.simulate_keystrokes("cmd-c");
        m.cx.run_until_parked();
        let text = m.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        assert_eq!(text.as_deref(), Some("name 1\nname 2"));
        let toast = m.cx.update(|_, cx| crate::workspace::title_bar::Toast::message(cx));
        assert!(toast.is_some(), "grid.copied");
    }

    #[gpui_kit::test]
    fn mod_c_without_selection_does_nothing(cx: &mut TestAppContext) {
        let mut m = mount_light(cx, ints(4));
        m.cx.update(|_, cx| cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("before".into())));
        let grid = m.grid.clone();
        m.cx.update(|window, cx| {
            let focus = grid.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        m.cx.simulate_keystrokes("cmd-c");
        m.cx.run_until_parked();
        let text = m.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        assert_eq!(text.as_deref(), Some("before"));
    }

    #[gpui_kit::test]
    fn drag_shows_ellipsis_summary(cx: &mut TestAppContext) {
        let mut m = mount_light(cx, ints(10));
        let (from, to) = (m.bounds("grid-td-0-0").center(), m.bounds("grid-td-3-1").center());
        m.cx.simulate_mouse_down(from, MouseButton::Left, mods(false, false));
        m.cx.run_until_parked();
        let summary = m.summary().expect("summary");
        assert_eq!((summary.sum.as_str(), summary.average.as_str()), ("…", "…"));
        m.cx.simulate_mouse_move(to, MouseButton::Left, mods(false, false));
        m.cx.run_until_parked();
        let range = m.selection().range().expect("range");
        assert_eq!((range.start, range.end), (CellPos::new(0, 0), CellPos::new(3, 1)));
        let summary = m.summary().expect("summary");
        assert_eq!((summary.summary.cells, summary.summary.rows, summary.sum.as_str()), (8, 4, "…"));
        m.cx.simulate_mouse_up(to, MouseButton::Left, mods(false, false));
        m.cx.run_until_parked();
        let summary = m.summary().expect("summary");
        // ids 0..=3 count; the names do not.
        assert_eq!((summary.summary.numeric, summary.sum.as_str(), summary.average.as_str()), (4, "6", "1.5"));
    }

    #[gpui_kit::test]
    fn set_source_resets_selection(cx: &mut TestAppContext) {
        let mut m = mount_light(cx, ints(10));
        m.click("grid-td-2-1", mods(false, false));
        assert!(m.selection().range().is_some());
        let grid = m.grid.clone();
        m.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.set_source(GridSource::new(ints(10)), cx)));
        // `DG:9702-9703`: a new page or a new run drops the selection.
        assert!(m.selection().kind().is_none());
    }

    /// B2: an in-place refresh (`prepareFullReload`, `DG:4085-4100`) keeps the selected cell on
    /// its row, wherever the row moved (`DG:9715-9717`), and the detail panel with it. A result of
    /// another grid revision (a new run, `QS:4711`) is a new dataset and drops both.
    #[gpui_kit::test]
    fn refresh_restores_selection_on_same_revision(cx: &mut TestAppContext) {
        let shifted = || {
            let mut rows: Vec<Value> = vec![json!([-1, "new"])];
            rows.extend((0..10).map(|i| json!([i, format!("name {i}")])));
            compact(json!({ "columns": ["id", "name"], "column_types": ["integer", "text"], "rows": rows }))
        };
        let mut m = mount_light(cx, ints(10));
        m.click("grid-td-2-1", mods(false, false));
        let grid = m.grid.clone();
        m.cx.update(|_, cx| {
            grid.update(cx, |grid, cx| {
                grid.show_cell_details(2, 1, cx);
                grid.refresh(cx);
                assert!(grid.refresh_restore.is_armed());
                grid.set_source(GridSource::new(shifted()), cx);
            })
        });
        assert_eq!(m.selection().range().map(|range| range.start), Some(CellPos::new(3, 1)), "the row moved down");
        m.cx.update(|_, cx| assert_eq!(grid.read(cx).detail_target(), Some((3, 1))));

        // Not armed: a page swap drops the selection.
        m.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.set_source(GridSource::new(ints(10)), cx)));
        assert!(m.selection().kind().is_none());

        // Armed, but the answer is another revision: a new run.
        m.click("grid-td-2-1", mods(false, false));
        m.cx.update(|_, cx| {
            grid.update(cx, |grid, cx| {
                grid.refresh(cx);
                grid.set_source(GridSource { revision: 7, ..GridSource::new(shifted()) }, cx);
            })
        });
        assert!(m.selection().kind().is_none());
        m.cx.update(|_, cx| assert!(!grid.read(cx).refresh_restore.is_armed()));
    }

    #[test]
    fn source_defaults_are_a_single_unpaged_result() {
        let source = GridSource::new(ints(1));
        assert_eq!((source.page_offset, source.page_size, source.all_rows_loaded), (0, 100, true));
        assert_eq!(source.context.as_str(), "results");
    }
}

// ---- View options (P2.5 Task 7) -----------------------------------------------------------
//
// The `dataGridRef` API the wrench popover reads (`ContentArea.vue:1704-1717`).

/// A row of the default-copy dropdown (`DataGridToolbarMenuItem`, `DG:7486-7496`).
#[derive(Clone, Debug, PartialEq)]
pub struct CopyPreferenceItem {
    pub value: &'static str,
    pub label: gpui_kit::SharedString,
    pub disabled: bool,
    pub separator_before: bool,
}

/// `extractorUnavailableForDatabase` (`dataGridCopyExtractor.ts:55-61`).
fn copy_extractor_unavailable(extractor: &str, db_type: Option<DatabaseType>) -> bool {
    let db = db_type.and_then(|db| serde_json::to_value(db).ok()).and_then(|v| v.as_str().map(str::to_owned));
    let db = db.as_deref().unwrap_or("");
    match extractor {
        "sql-updates" => matches!(db, "neo4j" | "tdengine"),
        "where-clause" | "sql-select" => matches!(db, "neo4j" | "tdengine" | "mongodb"),
        _ => false,
    }
}

/// `copyPreferenceLabel` + `copyExtractorLabel` (`DG:7451-7481`).
pub fn copy_preference_label(value: &str, settings: &GridSettings, cx: &App) -> gpui_kit::SharedString {
    use crate::i18n::{t, t_args};
    let with_headers = |format: &str| t_args(cx, "grid.copyExtractorWithHeaders", &[("format", format)]);
    match value {
        "smart" => t(cx, "grid.copyExtractorSmart"),
        "raw" => t(cx, "grid.copyExtractorRaw"),
        "tsv" => "TSV".into(),
        "tsv-with-headers" => with_headers("TSV"),
        "csv" => "CSV".into(),
        "csv-with-headers" => with_headers("CSV"),
        "pipe-separated" => t(cx, "grid.copyExtractorPipeSeparated"),
        "dsv" => "DSV".into(),
        "json" => t(cx, "grid.copyExtractorJsonArray"),
        "json-lines" => "JSON Lines".into(),
        "one-row" => t(cx, "grid.copyExtractorOneRow"),
        "sql-in-list" => t(cx, "grid.copyExtractorSqlInList"),
        "sql-inserts" => {
            let exclude = settings.extractor_options["sql"]["excludePrimaryKeysFromInsert"].as_bool() == Some(true);
            t(
                cx,
                if exclude {
                    "grid.copyExtractorSqlInsertsWithoutPrimaryKeys"
                } else {
                    "grid.copyExtractorSqlInsertsWithPrimaryKeys"
                },
            )
        }
        "sql-updates" => t(cx, "grid.copyExtractorSqlUpdates"),
        "sql-select" => t(cx, "grid.copyExtractorSqlSelect"),
        "where-clause" => t(cx, "grid.copyExtractorWhereClause"),
        "markdown" => "Markdown".into(),
        "html" => "HTML".into(),
        "xml" => "XML".into(),
        "pretty" => t(cx, "grid.copyExtractorPretty"),
        other => other.to_string().into(),
    }
}

/// `copyPreferenceMenuItems` (`DG:7486-7496`): the 18 preferences in Vue's order, with the
/// separators of `DATA_GRID_COPY_EXTRACTOR_DESCRIPTORS` (before json, sql-in-list, markdown).
/// `has_primary_keys` is `tableMeta.primaryKeys.length > 0`; a query result has no table meta.
pub fn copy_preference_items(
    settings: &GridSettings,
    db_type: Option<DatabaseType>,
    has_primary_keys: bool,
    cx: &App,
) -> Vec<CopyPreferenceItem> {
    super::settings::COPY_PREFERENCES
        .iter()
        .map(|&value| CopyPreferenceItem {
            value,
            label: copy_preference_label(value, settings, cx),
            disabled: value != "smart"
                && (copy_extractor_unavailable(value, db_type) || (value == "sql-updates" && !has_primary_keys)),
            separator_before: matches!(value, "json" | "sql-in-list" | "markdown"),
        })
        .collect()
}

impl DataGrid {
    /// `allNullColumnCount`: the all-NULL columns of the result (scanned on demand; the scan
    /// stops as soon as no candidate column is left).
    pub fn all_null_count(&self) -> usize {
        self.all_null_flags().iter().filter(|flag| **flag).count()
    }

    /// The all-NULL flags of the current result, scanned once per result (Vue's
    /// `allNullColumnCount` is a `computed`).
    fn all_null_flags(&self) -> Rc<[bool]> {
        let mut cache = self.all_null_cache.borrow_mut();
        if let Some((result, flags)) = cache.as_ref() {
            if Arc::ptr_eq(result, &self.data.result) {
                return flags.clone();
            }
        }
        let flags: Rc<[bool]> = all_null_columns(&self.data.result).into();
        *cache = Some((self.data.result.clone(), flags.clone()));
        flags
    }

    #[cfg(test)]
    pub(crate) fn all_null_cache_ptr(&self) -> Option<*const [bool]> {
        self.all_null_cache.borrow().as_ref().map(|(_, f)| Rc::as_ptr(f))
    }

    /// `nullColumnsHidden`: the `dataGridHideNullColumns` setting (`DG:393`).
    pub fn null_columns_hidden(&self) -> bool {
        self.data.settings.hide_null_columns
    }

    /// `canToggleAllNullColumns` (`useDataGridColumnLayout.ts:134`).
    pub fn can_toggle_all_null_columns(&self) -> bool {
        self.null_columns_hidden() || (self.all_null_count() > 0 && self.data.result.columns.len() > 1)
    }

    /// `toggleAllNullColumns`: writes `dataGridHideNullColumns` (`DG:1962`); the grids follow
    /// through the settings observer.
    pub fn toggle_all_null_columns(&mut self, cx: &mut Context<Self>) {
        if !self.can_toggle_all_null_columns() {
            return;
        }
        super::settings::update_grid_setting("dataGridHideNullColumns", (!self.null_columns_hidden()).into(), cx);
    }

    /// `copyPreferenceMenuItems` for this grid.
    pub fn copy_preference_items(&self, cx: &App) -> Vec<CopyPreferenceItem> {
        copy_preference_items(&self.data.settings, self.meta.db_type, false, cx)
    }

    /// `setDefaultCopyPreference`: a disabled or unknown item is ignored.
    pub fn set_default_copy_preference(&mut self, value: &str, cx: &mut Context<Self>) {
        let items = self.copy_preference_items(cx);
        if let Some(item) = items.iter().find(|item| item.value == value && !item.disabled) {
            super::settings::update_grid_setting("dataGridCopyExtractor", item.value.into(), cx);
        }
    }
}

// ------------------------------------------------------------------------------------------------
// Toolbar (Task 6): the pieces of `toolbar.rs`, `columns_popover.rs` and `go_to_column.rs` that
// need the grid's private state.
// ------------------------------------------------------------------------------------------------

impl DataGrid {
    /// `onToolbarRefresh` (`DG:4102-4114`), also behind Mod+R, the context-menu Refresh and the
    /// auto-refresh tick: emits the page on screen (`(currentPage - 1) * pageSize`, `pageSize`);
    /// a query tab ignores it and re-runs from the first page (`QuerySurface::reload`).
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        // `if (transactionActive.value) discardChanges()` (`DG:4103-4105`, P2.6 Task 6).
        if self.transaction_active() {
            self.discard_changes(cx);
        }
        // `prepareFullReload` (`DG:4085-4100`): a count on its way belongs to the old snapshot, and
        // the selection, the detail panel and the viewport anchor are captured for the next result.
        self.invalidate_manual_total();
        let snapshot = self.capture_for_refresh(cx);
        self.refresh_restore.arm(self.meta.revision, snapshot);
        // `onToolbarRefresh` (`DG:4106-4111`): an edited, not yet applied WHERE / ORDER BY sends the
        // reload back to the first page, and counts as applied from then on.
        let reset_to_first_page = self.has_pending_conditions();
        self.mark_conditions_applied();
        let offset = if reset_to_first_page { 0 } else { self.meta.page_offset };
        cx.emit(DataGridEvent::Reload { offset, limit: self.meta.page_size });
    }

    /// `reloadCurrentData` (`useDataGridEditor.ts:1677-1680`) after a save or a Rollback (R4):
    /// `prepareFullReload` and the page on screen; the view state comes back over the new rows.
    pub fn reload_current_page(&mut self, cx: &mut Context<Self>) {
        self.invalidate_manual_total();
        let snapshot = self.capture_for_refresh(cx);
        self.refresh_restore.arm(self.meta.revision, snapshot);
        cx.emit(DataGridEvent::Reload { offset: self.meta.page_offset, limit: self.meta.page_size });
    }

    fn column_comment(&self, column: usize) -> Option<String> {
        let comment = self.meta.header_meta.as_ref()?.comments.get(column)?.trim();
        (!comment.is_empty()).then(|| comment.to_owned())
    }

    /// `goToColumnItems`: every column in result order.
    pub fn column_lookup_items(&self) -> Vec<super::toolbar_rules::ColumnLookupItem> {
        let columns = &self.data.columns;
        self.data
            .result
            .columns
            .iter()
            .enumerate()
            .map(|(index, name)| super::toolbar_rules::ColumnLookupItem {
                index,
                name: if name.is_empty() { format!("#{}", index + 1) } else { name.clone() },
                // `sourceColumns[index]` of the query's write target (`DG:2058`).
                source_name: self
                    .edit_state()
                    .target()
                    .and_then(|target| target.source_columns.as_ref())
                    .and_then(|sources| sources.get(index).cloned().flatten()),
                comment: self.column_comment(index),
                visible: !columns.is_hidden(index),
                display_position: columns.order().iter().position(|col| *col == index).unwrap_or(index),
            })
            .collect()
    }

    /// `orderedColumnLayoutOptions`: every column in display order, hidden ones included.
    pub fn column_layout_options(&self) -> Vec<super::toolbar_rules::ColumnLookupItem> {
        let items = self.column_lookup_items();
        self.data.columns.order().iter().filter_map(|index| items.get(*index).cloned()).collect()
    }

    /// Changes the column layout, saves it for the layout scope (`persistColumnLayoutImmediately`)
    /// and rebuilds the table.
    pub(super) fn edit_columns(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut super::columns::ColumnModel)) {
        edit(&mut Rc::make_mut(&mut self.data).columns);
        if let Some(scope) = self.meta.layout_scope.clone() {
            let keys = column_order_keys(&self.data.result.columns, &self.data.result.columns);
            let layout = self.data.columns.layout(&keys);
            layout_store::save(&scope, &layout, cx);
        }
        // The display columns moved: a selection in display coordinates no longer applies.
        self.selection.borrow_mut().clear();
        self.push_data(cx);
        cx.notify();
    }

    /// `toggleColumnVisibility(columnIndex)`.
    pub fn toggle_column_visibility(&mut self, column: usize, cx: &mut Context<Self>) {
        let hidden = self.data.columns.is_hidden(column);
        self.edit_columns(cx, |columns| columns.set_hidden(column, !hidden));
    }

    /// `invertColumnVisibility`.
    pub fn invert_column_visibility(&mut self, cx: &mut Context<Self>) {
        self.edit_columns(cx, |columns| columns.invert_hidden());
    }

    /// `showAllColumns`.
    pub fn show_all_columns(&mut self, cx: &mut Context<Self>) {
        self.edit_columns(cx, |columns| columns.show_all());
    }

    /// `resetColumnOrder`.
    pub fn reset_column_order(&mut self, cx: &mut Context<Self>) {
        self.edit_columns(cx, |columns| columns.reset_order());
    }

    /// `moveDisplayableColumn(from, to)`: positions in the full, hidden-inclusive order.
    pub fn move_displayable_column(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        let order = super::toolbar_rules::move_displayable(self.data.columns.order(), from, to);
        self.edit_columns(cx, |columns| columns.set_displayable_order(order));
    }

    /// The WHERE input of the condition row (a sibling input of the grid; the focus tests use it).
    pub fn where_input_state(&self) -> &Entity<gpui_kit::component::input::InputState> {
        &self.query_controls.where_input
    }

    /// `highlightedColumnIndex` and its 1.4 s timer (`DG:2166-2170`); a newer jump restarts it.
    fn highlight_column(&mut self, column: usize, cx: &mut Context<Self>) {
        self.highlight_generation += 1;
        let generation = self.highlight_generation;
        self.update_marks(cx, |marks| marks.highlighted_column = Some(column));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(GO_TO_HIGHLIGHT).await;
            this.update(cx, |this, cx| {
                if this.highlight_generation == generation {
                    this.update_marks(cx, |marks| marks.highlighted_column = None);
                }
            })
            .ok();
        })
        .detach();
    }

    /// `scrollToColumnIndex` (`DG:2159-2184`): a hidden column is shown first, then the body
    /// scrolls so the column is centred.
    pub fn scroll_to_column(&mut self, column: usize, cx: &mut Context<Self>) {
        if column >= self.data.columns.column_count() {
            return;
        }
        if self.data.columns.is_hidden(column) {
            self.toggle_column_visibility(column, cx);
        }
        let columns = &self.data.columns;
        let Some(position) = columns.visible().iter().position(|col| *col == column) else { return };
        self.highlight_column(column, cx);
        let columns = &self.data.columns;
        // A frozen column is always in view, and the columns before the target that scroll are the
        // non-frozen ones: GPUI draws the frozen ones outside the scrolling content, where Vue's
        // sticky columns live inside it (`useDataGridColumnLayout.ts:500-512`).
        let frozen = columns.frozen();
        if position < frozen {
            return;
        }
        let before: f32 = columns.visible()[frozen..position].iter().map(|col| columns.width(*col)).sum();
        let width = columns.width(column);
        let viewport = f32::from(self.table.read(cx).horizontal_scroll_handle.bounds().size.width) / rem_scale(cx);
        self.set_scroll(None, Some((before - viewport / 2. + width / 2.).max(0.)), cx);
    }
}

// Task 9: what the search and the cell detail panel (`search.rs`, `cell_detail.rs`) need of the grid.
impl DataGrid {
    /// Drops the selection, any drag and the detail panel: a different set of display rows is coming
    /// (`DG:9702-9703`).
    pub(super) fn reset_selection(&mut self) {
        self.selection.borrow_mut().clear();
        self.drag = None;
        self.detail = super::cell_detail::DetailState::default();
    }

    /// The selected rows by identity (`selectedRowIds`, `useDataGridSelection.ts:73`); `None`
    /// without a row selection. Only the selected rows are listed, never their cells.
    pub(super) fn selected_row_refs(&self) -> Option<Vec<RowRef>> {
        let rows = self.display_rows();
        let selection = self.selection();
        if !selection.has_row_selection() {
            return None;
        }
        Some(
            selection
                .selected_rows()
                .iter()
                .copied()
                .filter(|row| *row < rows)
                .map(|row| self.data.row_ref(row))
                .collect(),
        )
    }

    /// Selects `kept` again wherever those rows are shown now (B6). Vue's selection holds row ids,
    /// so an undo, a filter or an inserted row never moves it onto other rows; this grid stores
    /// display rows, so every change of the shown rows maps them back. A row that is no longer
    /// shown drops out (parity-gaps "Row selection of hidden rows"). One pass over the display
    /// rows, whatever the selection size.
    pub(super) fn reselect_rows(&mut self, kept: &[RowRef], cx: &mut Context<Self>) {
        let wanted: std::collections::HashSet<RowRef> = kept.iter().copied().collect();
        let mut displays = BTreeSet::new();
        if !wanted.is_empty() {
            for display in 0..self.display_rows() {
                if wanted.contains(&self.data.row_ref(display)) {
                    displays.insert(display);
                    if displays.len() == wanted.len() {
                        break;
                    }
                }
            }
        }
        let same = *self.selection().selected_rows() == displays;
        if !same {
            self.update_selection(cx, |selection| selection.replace_rows(displays));
        }
    }

    /// The shown rows' maps; holding the `Arc`s keeps a later comparison by address sound.
    pub(super) fn view_identity(&self) -> ViewIdentity {
        ViewIdentity(self.data.display_map.clone(), self.data.row_order.clone())
    }

    /// Runs `f` (which may change the shown rows) and keeps the row selection on the same rows.
    pub(super) fn follow_selected_rows<R>(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Self, &mut Context<Self>) -> R,
    ) -> R {
        let kept = self.selected_row_refs();
        let before = kept.as_ref().map(|_| self.view_identity());
        let out = f(self, cx);
        if let (Some(kept), Some(before)) = (kept, before) {
            if self.view_identity() != before {
                self.reselect_rows(&kept, cx);
            }
        }
        out
    }
}

/// The display map and the row order of one moment (see [`DataGrid::view_identity`]).
pub(super) struct ViewIdentity(Option<Arc<[RowRef]>>, Option<Arc<[u32]>>);

impl PartialEq for ViewIdentity {
    fn eq(&self, other: &Self) -> bool {
        fn same<T: ?Sized>(a: &Option<Arc<T>>, b: &Option<Arc<T>>) -> bool {
            match (a, b) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            }
        }
        same(&self.0, &other.0) && same(&self.1, &other.1)
    }
}

impl DataGrid {
    /// `detailColumnType` (`dataGridDetail.ts:201-205`): the table-metadata type, else the result's.
    pub(super) fn detail_column_type(&self, col: usize) -> Option<String> {
        let meta = self.meta.header_meta.as_ref().and_then(|meta| meta.full_types.get(col));
        let result = self.data.result.column_types.get(col);
        [meta, result].into_iter().flatten().map(|ty| ty.trim()).find(|ty| !ty.is_empty()).map(str::to_owned)
    }
}

// Task 8: what the footer (`footer.rs`) reads from the grid, and the no-columns body.
impl DataGrid {
    /// `(pageOffset, pageSize, allRowsLoaded)`.
    pub(super) fn page_props(&self) -> (usize, usize, bool) {
        (self.meta.page_offset, self.meta.page_size, self.meta.all_rows_loaded)
    }

    /// The table, or `grid.querySuccess` for a result without columns (`DG:13303-13305`).
    pub(super) fn render_body_or_success(&self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        if self.data.result.columns.is_empty() {
            let theme = DbxTheme::get(cx);
            return div()
                .id("grid-query-success")
                .debug_selector(|| "grid-query-success".into())
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(crate::i18n::t(cx, "grid.querySuccess"))
                .into_any_element();
        }
        result_table(&self.table, cx).into_any_element()
    }
}

/// The Mongo cell codec (`mongoCollectionGrid`, R12): the grid reads, edits and hands out cells through
/// `document::values` while the flag is set; every other grid is untouched.
impl DataGrid {
    /// `mongoCollectionGrid`.
    pub fn mongo_collection_grid(&self) -> bool {
        self.data.mongo
    }

    /// `formatCell` (`DG:6198-6202`).
    pub fn display_text(&self, value: &serde_json::Value, column_type: Option<&str>) -> gpui_kit::SharedString {
        if self.data.mongo {
            if let Some(text) = crate::document::values::grid_display_text(value) {
                return text.into();
            }
        }
        super::cell_text_for_column(value, column_type, self.data.max_chars)
    }

    /// `cellEditorTextForValue` (`DG:3896-3899`).
    pub fn editor_text(&self, value: &serde_json::Value, col: usize, column_type: Option<&str>) -> String {
        if self.data.mongo {
            if let Some(text) = crate::document::values::grid_editor_text(value) {
                return text;
            }
        }
        self.edit.editor_text(value, col, column_type)
    }

    /// `normalizeEditorInput`.
    pub fn editor_input(&self, text: &str) -> String {
        if self.data.mongo {
            crate::document::values::grid_input_value(text)
        } else {
            text.to_owned()
        }
    }

    /// `nullValue()` (`DG:5879`, `generatedGridValue` `DG:8299`): the sentinel in a Mongo grid, where an empty cell
    /// is a missing field.
    pub fn null_value(&self) -> serde_json::Value {
        if self.data.mongo {
            serde_json::Value::String(crate::document::values::GRID_NULL.to_owned())
        } else {
            serde_json::Value::Null
        }
    }

    /// `coerceCellValue` of a typed text. In a Mongo grid a non-finite number (`1e400`, `Infinity`) is
    /// an explicit BSON null, not a missing field: Vue's `coerceDataGridCellValue` returns `Infinity`
    /// and `JSON.stringify` writes `null` into `$set` (`dataGridCellCoercion.ts:46-55`).
    pub(crate) fn coerce_text(
        &self,
        text: &str,
        col: usize,
        old: Option<&serde_json::Value>,
        empty_string_as_null: bool,
    ) -> serde_json::Value {
        let value = self.edit.coerce(text, col, old, empty_string_as_null);
        self.keep_non_finite_as_null(text, value)
    }

    /// `coerceCommittedCellValue` with the same non-finite rule as [`Self::coerce_text`].
    pub(crate) fn coerce_committed_text(
        &self,
        text: &str,
        col: usize,
        current: &serde_json::Value,
        original: &serde_json::Value,
    ) -> serde_json::Value {
        let value = self.edit.coerce_committed(text, col, current, original);
        self.keep_non_finite_as_null(text, value)
    }

    fn keep_non_finite_as_null(&self, text: &str, value: serde_json::Value) -> serde_json::Value {
        if self.data.mongo && value.is_null() && !text.trim().is_empty() && !text.trim().eq_ignore_ascii_case("null") {
            self.null_value()
        } else {
            value
        }
    }
}

// P2.6 Task 2: what a data tab's header (`table_data/header.rs`) draws for the grid.
impl DataGrid {
    /// The Columns trigger of the data header (`<DataGridColumnLayoutPopover :grid="dataGridRef">`,
    /// `CA:2052`), shown when the result has columns. Its panel is drawn by the grid's toolbar,
    /// anchored to this trigger.
    pub fn columns_trigger(&mut self, cx: &mut Context<Self>) -> Option<gpui_kit::AnyElement> {
        if self.data.result.columns.is_empty() {
            return None;
        }
        let theme = DbxTheme::get(cx);
        let (button, _) = self.render_columns_button(false, &theme, cx);
        Some(button)
    }
}

// ---------------------------------------------------------------- editing (P2.6 Task 5)

/// A cell of the selection the edit reaches: where it shows and what it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EditableCell {
    display: CellPos,
    row: RowRef,
    col: usize,
}

impl DataGrid {
    /// The pending overlay (`dirtyRows`, `newRows`, `deletedRows`).
    pub fn pending(&self) -> Ref<'_, PendingChanges> {
        self.edit.pending.borrow()
    }

    /// The editing state (target, flags, open editor).
    pub fn edit_state(&self) -> &EditState {
        &self.edit
    }

    /// `props.editable`.
    pub fn editable(&self) -> bool {
        self.edit.editable()
    }

    /// The cell whose editor is open: (row, result column).
    pub fn editing_cell(&self) -> Option<(RowRef, usize)> {
        self.edit.editing.as_ref().map(|edit| (edit.row, edit.col))
    }

    /// The open editor (tests and Task 6 read its kind).
    pub fn editor(&self) -> Option<&super::edit::editors::CellEditor> {
        self.edit.editing.as_ref().map(|edit| &edit.editor)
    }

    /// A query result's editability arrived (`applyQueryMetadataPatch`, `QS:5447`): the save target
    /// or the read-only reason, and the header metadata (P2.5 R6). The rows stay.
    pub fn set_edit(
        &mut self,
        target: Option<EditTarget>,
        reason: Option<QueryEditabilityReason>,
        header_meta: Option<HeaderMeta>,
        cx: &mut Context<Self>,
    ) {
        self.drop_editor();
        let result = self.data.result.clone();
        self.edit.configure(target, reason, &result);
        if header_meta != self.meta.header_meta {
            self.meta.header_meta = header_meta;
            self.rebuild(result, None, cx);
        } else {
            self.push_data(cx);
        }
        cx.notify();
    }

    /// `.data-grid--has-save-error`: the dirty cells take the error fills (Task 6 sets it).
    pub fn set_save_error(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.edit.save_error != on {
            self.edit.save_error = on;
            self.refresh_edit_marks(cx);
        }
    }

    /// Changes the pending overlay and repaints (the hook Tasks 6 and 7 use: discard after a save,
    /// add / delete / clone rows). Emits [`DataGridEvent::PendingChanged`] when it moved.
    pub fn update_pending<R>(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut PendingChanges) -> R) -> R {
        let before = self.edit.pending.borrow().generation();
        let out = f(&mut self.edit.pending.borrow_mut());
        if self.edit.pending.borrow().generation() != before {
            self.pending_changed(cx);
        }
        out
    }

    /// The overlay moved: the display map (new rows), the paint and the owner.
    pub(super) fn pending_changed(&mut self, cx: &mut Context<Self>) {
        let (count, generation) = {
            let pending = self.edit.pending.borrow();
            (pending.count(), pending.generation())
        };
        // `touchPendingChanges` clears the save error.
        self.edit.save_error = false;
        self.save.error = None;
        let rows_before = self.display_rows();
        // The overlay moved but the display map is still the old one, so the selected rows resolve
        // to the rows the user picked; they are selected again under the new map below (B6).
        let kept_rows = self.selected_row_refs();
        let view_before = self.view_identity();
        self.push_data(cx);
        // An edited cell can start or stop matching (`getCellSearchText` reads the shown value), and
        // pending rows shift the match rows.
        // The value filters read the shown (edited) values (`getRowData`): an edit can move a row in
        // or out of the view (`localFilteredRows`).
        let local_active = self.has_local_column_filters();
        if local_active {
            self.recompute_base();
        }
        if local_active || self.display_rows() != rows_before || !self.search.deferred.is_empty() {
            self.rerun_search(cx);
        }
        if let Some(kept) = kept_rows {
            if self.view_identity() != view_before {
                self.reselect_rows(&kept, cx);
            }
        }
        cx.emit(DataGridEvent::PendingChanged { count, generation });
        // `watch([pendingChangeCount, pendingChangesVersion], schedulePreviewRefresh)` (`DG:3746`).
        self.schedule_preview_refresh(cx);
        cx.notify();
    }

    /// The paint's view of the editing state, without rebuilding the columns.
    pub(super) fn refresh_edit_marks(&mut self, cx: &mut Context<Self>) {
        let view = self.edit.view();
        self.table.update(cx, |table, cx| {
            table.delegate_mut().marks.edit = Some(view);
            cx.notify();
        });
        cx.notify();
    }

    /// `displayRowRefs` with the pending new rows merged into the shown rows (`DG:4336-4385`).
    pub(super) fn sync_display_map(&mut self) {
        // The row-status filter (`matchesRowStatusFilter`, P2.6 Task 6) also needs the map. The
        // quick-entry exception for the row being edited (`DG:4346`) is not ported: the quick
        // entry row is not built (R7).
        let filter = self.save.status_filter;
        let map: Option<Arc<[RowRef]>> = {
            let pending = self.edit.pending.borrow();
            if pending.new_rows().is_empty() && filter == super::edit::pending::RowStatusFilter::All {
                None
            } else {
                let order = self.data.row_order.clone();
                let total = u32::try_from(self.data.result.rows.len()).unwrap_or(u32::MAX);
                let source = move || -> Box<dyn Iterator<Item = u32>> {
                    match order.clone() {
                        Some(order) => Box::new((0..order.len()).map(move |index| order[index])),
                        None => Box::new(0..total),
                    }
                };
                pending.display_rows(&source, filter)
            }
        }
        .map(|rows: Vec<RowRef>| {
            // A new row passes the value filters like a loaded one (`DG:4360`).
            if self.has_local_column_filters() {
                let kept: Vec<RowRef> = rows
                    .into_iter()
                    .filter(|row| !matches!(row, RowRef::New(_)) || self.new_row_matches_local_filters(*row))
                    .collect();
                Arc::from(kept)
            } else {
                Arc::from(rows)
            }
        });
        let same = match (&map, &self.data.display_map) {
            (None, None) => true,
            (Some(a), Some(b)) => a[..] == b[..],
            _ => false,
        };
        if !same {
            Rc::make_mut(&mut self.data).display_map = map;
        }
    }

    /// The loaded value of a cell: the result's for a source row, the clone source's for a cloned
    /// new row, else NULL (the baseline `set_cell` compares with).
    pub(super) fn original_value(&self, row: RowRef, col: usize) -> serde_json::Value {
        let rows = &self.data.result.rows;
        let source = match row {
            RowRef::Source(index) => Some(index),
            RowRef::New(_) => self.edit.pending.borrow().clone_source(row),
        };
        source.and_then(|index| rows.value(index as usize, col)).unwrap_or(serde_json::Value::Null)
    }

    /// The shown value of a cell (`item.data[col]`): the pending value, else the loaded one.
    pub(super) fn current_value(&self, row: RowRef, col: usize) -> serde_json::Value {
        let pending = self.edit.pending.borrow().value(row, col).cloned();
        match (pending, row) {
            (Some(value), _) => value,
            (None, RowRef::New(_)) => serde_json::Value::Null,
            (None, RowRef::Source(_)) => self.original_value(row, col),
        }
    }

    /// The result column of display column `display`.
    pub(super) fn actual_col(&self, display: usize) -> Option<usize> {
        self.data.columns.visible().get(display).copied()
    }

    /// `editableSelectionCells` (`DG:8223-8246`): the range, else the selected columns over every
    /// row, keeping the cells `canEditCellItem` allows.
    fn editable_selection_cells(&self) -> Vec<EditableCell> {
        let rows = self.display_rows();
        let sel = self.selection.borrow();
        let mut positions: Vec<CellPos> = Vec::new();
        if let Some(range) = sel.range() {
            for row in range.start.row..=range.end.row.min(rows.saturating_sub(1)) {
                for col in range.start.col..=range.end.col {
                    positions.push(CellPos::new(row, col));
                }
            }
        } else {
            for row in 0..rows {
                for col in sel.selected_columns() {
                    positions.push(CellPos::new(row, *col));
                }
            }
        }
        drop(sel);
        if rows == 0 {
            return Vec::new();
        }
        positions
            .into_iter()
            .filter_map(|display| {
                let col = self.actual_col(display.col)?;
                let row = self.data.row_ref(display.row);
                self.edit.can_edit_cell(row, col).then_some(EditableCell { display, row, col })
            })
            .collect()
    }

    /// `selectionHasEditableCells`.
    pub(super) fn selection_has_editable_cells(&self) -> bool {
        self.edit.editable() && !self.editable_selection_cells().is_empty()
    }

    /// `editSelectedCell` (`DG:8617-8625`): Enter opens the editor on the selection's first cell.
    fn edit_selected_cell(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(p) = self.selection.borrow().active() else { return false };
        self.start_cell_edit(p, false, None, false, window, cx)
    }

    /// `onCanvasDblClick` (`DG:6851-6868`): a read-only cell does nothing here (Vue's read-only text
    /// selection is a gap row); a boolean in checkbox mode toggles instead; else the editor opens,
    /// expanded when the content does not fit (`canvasCellContentOverflows`).
    fn edit_on_double_click(&mut self, p: CellPos, window: &mut Window, cx: &mut Context<Self>) {
        let Some(col) = self.actual_col(p.col) else { return };
        let row = self.data.row_ref(p.row);
        if !self.edit.can_edit_cell(row, col) {
            return;
        }
        if self.data.settings.boolean_checkbox && self.data.boolean.get(col).copied().unwrap_or(false) {
            let value = self.current_value(row, col);
            if super::edit::coercion::is_boolean_cell_value(&value) {
                return;
            }
        }
        let expanded = self.cell_overflows(row, col, window, cx);
        self.start_cell_edit(p, expanded, None, false, window, cx);
    }

    /// `canvasCellContentOverflows` (`DG:6871-6896`).
    fn cell_overflows(&self, row: RowRef, col: usize, window: &Window, cx: &App) -> bool {
        let value = self.current_value(row, col);
        let column_type = self.data.result.column_types.get(col).map(String::as_str);
        let display = self.display_text(&value, column_type).to_string();
        let edit_text = self.editor_text(&value, col, column_type);
        let width = self.data.columns.width(col);
        let font = grid_cell_font(&self.data.settings, cx);
        let overflows = measure_text(window, &display, font, self.data.settings.font_size)
            .is_some_and(|text_width| text_width > (width - 2. * super::GRID_CELL_PADDING_X).max(0.));
        super::edit::state::needs_expanded_editor(&edit_text, &display, overflows)
    }

    /// `beginInlineBulkEdit` (`DG:8248-8258`).
    fn begin_inline_bulk_edit(&mut self, initial: String, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.edit.editable() {
            return false;
        }
        let Some(first) = self.editable_selection_cells().into_iter().next() else { return false };
        self.start_cell_edit(first.display, false, Some(initial), true, window, cx)
    }

    /// Opens the editor of display cell `p` (`startEdit`, `useDataGridEditor.ts:819-838`).
    pub fn begin_edit(&mut self, p: CellPos, window: &mut Window, cx: &mut Context<Self>) {
        self.start_cell_edit(p, false, None, false, window, cx);
    }

    /// `startCellEdit` (`DG:3824-3834`): `initial` replaces the cell text (the bulk edit), else the
    /// editor text of the cell is shown selected.
    fn start_cell_edit(
        &mut self,
        p: CellPos,
        expanded: bool,
        initial: Option<String>,
        bulk: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use super::edit::coercion::{boolean_cell_editor_value, BOOLEAN_CELL_EDITOR_VALUES};
        use super::edit::editors::{choice_editor, expanded_editor, text_editor};
        use super::edit::state::{editor_kind, ActiveEdit, EditorKind};
        if self.edit.editing.is_some() {
            return false;
        }
        let Some(col) = self.actual_col(p.col) else { return false };
        if p.row >= self.display_rows() {
            return false;
        }
        let row = self.data.row_ref(p.row);
        if !self.edit.can_edit_cell(row, col) {
            return false;
        }
        let value = self.current_value(row, col);
        let result_type = self.data.result.column_types.get(col).cloned();
        let text = initial.clone().unwrap_or_else(|| self.editor_text(&value, col, result_type.as_deref()));
        let db = self.meta.db_type;
        let kind = editor_kind(self.edit.table_column(col), result_type.as_deref(), db, &value, expanded);
        let grid = cx.weak_entity();
        let editor = match &kind {
            EditorKind::Temporal(config) => text_editor(&text, Some(*config), window, cx),
            EditorKind::Boolean { nullable, initial_null } => choice_editor(
                BOOLEAN_CELL_EDITOR_VALUES.iter().map(|value| value.to_string()).collect(),
                *nullable,
                *initial_null,
                // `booleanEditorModelValue` (`DG:4024-4029`).
                boolean_cell_editor_value(&serde_json::Value::String(text.clone())).to_owned(),
                grid,
                self.edit.bounds.clone(),
                cx,
            ),
            EditorKind::Enum { values, nullable, initial_null } => choice_editor(
                values.clone(),
                *nullable,
                *initial_null,
                text.clone(),
                grid,
                self.edit.bounds.clone(),
                cx,
            ),
            EditorKind::Expanded => expanded_editor(&text, window, cx),
            EditorKind::Text => text_editor(&text, None, window, cx),
        };
        self.edit.bounds.clear();
        editor.focus(initial.is_none(), window, cx);
        let handle = editor.focus_handle(cx);
        // `@blur="commitEditFromCellBlur"`: focus leaving the editor (Tab, another pane) commits.
        let blur = cx.on_blur(&handle, window, |this, _, cx| {
            if this.edit.editing.is_some() {
                this.commit_editor(None, cx);
            }
        });
        self.edit.editing = Some(ActiveEdit { row, col, kind, editor, bulk, _blur: Some(blur) });
        self.scroll_cell_into_view(p, super::selection::ScrollAlign::Nearest, None, cx);
        self.refresh_edit_marks(cx);
        true
    }

    /// Closes the editor without applying it.
    pub(super) fn drop_editor(&mut self) {
        if self.edit.editing.take().is_some() {
            self.edit.bounds.clear();
        }
    }

    /// `cancelEdit` (`useDataGridEditor.ts:1100-1106`): Escape closes the editor; the grid keeps the
    /// focus.
    pub fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        if self.edit.editing.is_none() {
            return;
        }
        self.drop_editor();
        // `focusScrollerWithoutScrolling`: the grid takes the focus back on its next frame.
        self.edit.refocus = true;
        self.refresh_edit_marks(cx);
    }

    /// [`Self::cancel_edit`] with the focus handed back now.
    pub fn cancel_edit_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_edit(cx);
        self.edit.refocus = false;
        window.focus(&self.focus, cx);
    }

    /// `commitGridEdit` (`DG:8669-8673`): applies the editor's text and closes it; the grid takes
    /// the focus back on its next frame.
    pub fn commit_edit(&mut self, cx: &mut Context<Self>) {
        if self.edit.editing.is_some() {
            self.commit_editor(None, cx);
            self.edit.refocus = true;
            cx.notify();
        }
    }

    /// [`Self::commit_edit`] with the focus handed back now (Enter in the editor).
    pub fn commit_edit_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_editor(None, cx);
        window.focus(&self.focus, cx);
    }

    /// A pick in the dropdown (`selectValue`) or Enter on it (`None`).
    pub fn commit_choice(
        &mut self,
        pick: super::edit::editors::ChoicePick,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_editor(pick, cx);
        window.focus(&self.focus, cx);
    }

    /// `commitEdit` (`useDataGridEditor.ts:840-940`) and `commitBooleanGridEdit` /
    /// `commitInlineBulkEdit`. `pick` is a dropdown choice: `Some(None)` = NULL.
    fn commit_editor(&mut self, pick: Option<Option<String>>, cx: &mut Context<Self>) {
        use super::edit::coercion::parse_boolean_cell_editor_value;
        use super::edit::state::EditorKind;
        use super::edit::temporal::parse_temporal_input_value;
        use serde_json::Value;
        let Some(edit) = self.edit.editing.take() else { return };
        self.edit.bounds.clear();
        let raw = edit.editor.text(cx);
        // An explicit value skips the coercion (`options.explicitValue`).
        let explicit: Option<Value> = match (&edit.kind, &pick) {
            (EditorKind::Boolean { .. }, Some(choice)) => {
                parse_boolean_cell_editor_value(choice.as_deref()).map(|flag| flag.map_or(Value::Null, Value::Bool))
            }
            (EditorKind::Enum { .. }, Some(choice)) => Some(choice.clone().map_or(Value::Null, Value::String)),
            _ => None,
        };
        // `normalizeTextInputValue` (`TemporalCellEditor.vue:183-185`): R6.
        let text = match &edit.kind {
            EditorKind::Temporal(config) => parse_temporal_input_value(&raw, config.kind).unwrap_or_default(),
            _ => raw,
        };
        // `normalizeEditorInput` (`DG:3619, 5878`) and `nullValue` (`DG:5879`) of the Mongo collection grid.
        let text = self.editor_input(&text);
        let explicit = explicit.map(|value| if value.is_null() { self.null_value() } else { value });
        let before = self.edit.pending.borrow().generation();
        if edit.bulk {
            // `commitInlineBulkEdit`: the value goes to every editable selected cell, empty as NULL.
            let value: Option<String> = match &explicit {
                Some(Value::Null) => None,
                Some(Value::String(text)) => Some(text.clone()),
                Some(other) => Some(other.to_string()),
                None => Some(text),
            };
            self.fill_selection(value.as_deref(), true);
        } else if matches!(edit.kind, EditorKind::Boolean { .. }) && pick.is_none() {
            // Enter on the boolean dropdown commits the unchanged `editValue`, which
            // `coerceCommittedCellValue` keeps as the current value (a pick commits at once).
        } else {
            self.commit_cell(edit.row, edit.col, explicit, &text);
        }
        drop(edit);
        if self.edit.pending.borrow().generation() != before {
            self.pending_changed(cx);
        } else {
            self.refresh_edit_marks(cx);
        }
    }

    /// The single-cell branch of `commitEdit`.
    fn commit_cell(&mut self, row: RowRef, col: usize, explicit: Option<serde_json::Value>, text: &str) {
        if !self.edit.can_edit_cell(row, col) {
            return;
        }
        let original = self.original_value(row, col);
        let new_value = match row {
            RowRef::New(_) => {
                let old = self.current_value(row, col);
                explicit.unwrap_or_else(|| self.coerce_text(text, col, Some(&old), false))
            }
            RowRef::Source(_) => {
                let current = self.current_value(row, col);
                explicit.unwrap_or_else(|| self.coerce_committed_text(text, col, &current, &original))
            }
        };
        self.edit.pending.borrow_mut().set_cell(row, col, new_value, &original);
    }

    /// `applyCellValue` (`useDataGridEditor.ts:959-1052`) over the editable selection, as one undo
    /// step (`fillSelectionWithValue`, `DG:8000-8031`). `None` is NULL.
    pub(super) fn fill_selection(&mut self, value: Option<&str>, empty_string_as_null: bool) -> bool {
        let cells = self.editable_selection_cells();
        if cells.is_empty() {
            return false;
        }
        let values: Vec<(RowRef, usize, serde_json::Value, serde_json::Value)> = cells
            .iter()
            .map(|cell| {
                let original = self.original_value(cell.row, cell.col);
                let old = match cell.row {
                    RowRef::New(_) => self.current_value(cell.row, cell.col),
                    RowRef::Source(_) => original.clone(),
                };
                let new_value = match value {
                    None => self.null_value(),
                    Some(text) => self.coerce_text(text, cell.col, Some(&old), empty_string_as_null),
                };
                (cell.row, cell.col, new_value, original)
            })
            .collect();
        self.edit.pending.borrow_mut().batch(|pending| {
            for (row, col, value, original) in values {
                pending.set_cell(row, col, value, &original);
            }
        });
        true
    }

    /// `setSelectionNull` (`DG:8058-8061`): NULL into every editable selected cell, one undo step.
    pub fn set_selection_null(&mut self, cx: &mut Context<Self>) {
        if !self.edit.editable() || self.edit.editing.is_some() {
            return;
        }
        let before = self.edit.pending.borrow().generation();
        self.fill_selection(None, false);
        if self.edit.pending.borrow().generation() != before {
            self.pending_changed(cx);
        }
    }

    /// `cycleBooleanGridCell` (`DG:4035-4040`): true → false → NULL (when nullable) → true.
    pub(crate) fn cycle_boolean_cell(&mut self, p: CellPos, cx: &mut Context<Self>) -> bool {
        use super::edit::coercion::{is_boolean_cell_value, next_boolean_cell_value};
        let Some(col) = self.actual_col(p.col) else { return false };
        let row = self.data.row_ref(p.row);
        if self.edit.editing.is_some() || !self.edit.can_edit_cell(row, col) {
            return false;
        }
        let value = self.current_value(row, col);
        if !is_boolean_cell_value(&value) {
            return false;
        }
        // `isBooleanGridColumnNullable`: `is_nullable ?? true`.
        let nullable = self.edit.table_column(col).is_none_or(|info| info.is_nullable);
        let next = next_boolean_cell_value(&value, nullable).map(|flag| if flag { "true" } else { "false" });
        let original = self.original_value(row, col);
        let old = match row {
            RowRef::New(_) => value.clone(),
            RowRef::Source(_) => original.clone(),
        };
        let new_value = match next {
            Some(text) => self.coerce_text(text, col, Some(&old), false),
            None => serde_json::Value::Null,
        };
        let before = self.edit.pending.borrow().generation();
        self.edit.pending.borrow_mut().set_cell(row, col, new_value, &original);
        if self.edit.pending.borrow().generation() != before {
            self.pending_changed(cx);
        }
        true
    }

    /// `undoGridChange` (`DG:8768-8772`): not while a cell is being edited.
    pub fn undo(&mut self, cx: &mut Context<Self>) -> bool {
        if self.edit.editing.is_some() || !self.edit.pending.borrow().can_undo() {
            return false;
        }
        // An undone Add Row / Clone shifts the rows below it: `pending_changed` keeps the row
        // selection on its rows (B6).
        self.edit.pending.borrow_mut().undo();
        self.pending_changed(cx);
        true
    }

    /// `redoGridChange` (`DG:8774-8778`).
    pub fn redo(&mut self, cx: &mut Context<Self>) -> bool {
        if self.edit.editing.is_some() || !self.edit.pending.borrow().can_redo() {
            return false;
        }
        self.edit.pending.borrow_mut().redo();
        self.pending_changed(cx);
        true
    }

    /// `onCellContext` (`DG:9817-9834`): a right press on a body cell selects it unless it is already
    /// in the selection (or its row is selected), then opens the grid menu with the cell items.
    pub(crate) fn open_cell_context_menu(
        &mut self,
        p: CellPos,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.header.dropdown = None;
        let Some(actual) = self.actual_col(p.col) else { return };
        let (row_selected, cell_selected) = {
            let sel = self.selection.borrow();
            (sel.has_row_selection() && sel.row_selected(p.row), sel.contains(p))
        };
        if !row_selected && !cell_selected {
            self.update_selection(cx, |sel| {
                sel.click_cell(p, Mods::default());
                sel.end_drag();
            });
        }
        self.header.target = Some((p.col, actual));
        self.rows.context_cell = Some(p);
        self.capture_context_filter_target(p.col, p.row);
        let entries = self.cell_menu_entries(p.col);
        let items = to_menu_items(&entries, cx);
        self.header.menu.update(cx, |menu, cx| menu.open(position, items, window, cx));
        cx.notify();
    }

    /// The menu rows of a body-cell right click: the column group with `contextColumn`, the cell
    /// items (`createDataGridCellContextMenuItems`), the snapshot, export and Refresh.
    pub fn cell_menu_entries(&self, display: usize) -> Vec<GridMenuEntry> {
        let rows = self.display_rows();
        let sel = self.selection.borrow();
        let menu = HeaderGridMenu {
            column: HeaderMenuContext {
                header_column: false,
                context_column: true,
                can_copy_alter_sql: false,
                can_filter: self.can_use_where_search(),
                has_sort: self.header.sort.column.is_some(),
                sort_mode: self.header.sort.mode,
                database_sort_enabled: database_sort_supported(self.meta.db_type),
                frozen_count: self.data.columns.frozen(),
                context_visible_col: Some(display),
                has_column_selection: !sel.selected_columns().is_empty(),
                selected_column_names: sel.selected_columns().len(),
            },
            has_cell_selection: sel.has_cell_selection(rows),
            results_with_sql: self.meta.context.export_with_sql(&self.meta.sql),
            multi_row: sel.multi_row_count() > 1,
            editable: self.edit.editable(),
            has_editable_selection: false,
            cell: true,
            copy: None,
            rows: Vec::new(),
            rows_trailing_separator: false,
        };
        drop(sel);
        let menu = HeaderGridMenu {
            has_editable_selection: self.selection_has_editable_cells(),
            copy: Some(self.copy_menu_row()),
            rows: self.context_row_menu(),
            rows_trailing_separator: self.context_row_menu_shown(),
            ..menu
        };
        let mut entries = header_grid_menu(&menu);
        gate_later_plans(&mut entries, true);
        entries
    }

    /// The leading badges of the toolbar (`DG:11624-11645`): "Read-only result" with the reason as
    /// its tooltip, and "No primary key" on keyless editable tables.
    pub(super) fn render_edit_badges(&self, theme: &DbxTheme, cx: &App) -> Vec<gpui_kit::AnyElement> {
        use gpui_kit::InteractiveElement as _;
        let badge = |id: &'static str| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .flex()
                .flex_shrink_0()
                .h(ds(20.))
                .items_center()
                .gap_1()
                .rounded(ds(4.))
                .border_1()
                .px(ds(6.))
                .text_xs()
                .font_weight(gpui_kit::FontWeight::MEDIUM)
        };
        let mut out = Vec::new();
        let has_data = !self.data.result.columns.is_empty();
        if let Some(reason) = self.edit.read_only_badge(self.context() == GridContext::Results, has_data) {
            let key = serde_json::to_value(reason).ok().and_then(|value| value.as_str().map(str::to_owned));
            let tooltip = key.map(|key| crate::i18n::t(cx, &format!("grid.queryEditUnsupported.{key}")));
            let element = badge("grid-badge-readonly")
                .border_color(crate::theme::with_opacity(theme.muted_foreground, 0.3))
                .bg(crate::theme::with_opacity(theme.muted, 0.6))
                .text_color(theme.muted_foreground)
                .child(crate::i18n::t(cx, "grid.queryEditReadOnly"));
            out.push(
                crate::workspace::with_tooltip(element, tooltip.is_some(), tooltip.unwrap_or_default())
                    .into_any_element(),
            );
        }
        if self.edit.keyless_badge() {
            let amber = crate::theme::tailwind("amber-500");
            let text = crate::theme::tailwind(if theme.dark { "amber-300" } else { "amber-700" });
            let element = badge("grid-badge-keyless")
                .border_color(crate::theme::with_opacity(amber, 0.3))
                .bg(crate::theme::with_opacity(amber, 0.1))
                .text_color(text)
                .child(crate::query::result_pane::icon(crate::icons::IconName::KeyRound, 12., text))
                .child(crate::i18n::t(cx, "grid.keylessEditWarning"));
            out.push(
                crate::workspace::with_tooltip(element, true, crate::i18n::t(cx, "grid.keylessEditWarningHint"))
                    .into_any_element(),
            );
        }
        out
    }
}
