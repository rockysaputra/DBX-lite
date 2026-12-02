//! The result pane of a query tab: header (pin, close, run tabs, result-set chips, hide), the view
//! row, and the body (grid, Summary, Messages, loading, empty and error states). Mirrors the result
//! column of `ContentArea.vue` ("CA" below, `CA:1376-2025`) with `ResultSetNavigator.vue`,
//! `QueryResultViewSwitcher.vue`, `QueryResultToolbarActions.vue`, `QueryMessagesView.vue`,
//! `QueryLoadingState.vue`, `QueryErrorActions.vue` and `ErrorBanner.vue`.
//!
//! Two entities:
//! - [`ResultModel`]: the tab's [`QueryResults`] plus the state Vue keeps on the content area
//!   (`activeOutputView`, `resultsPaneOpen`, the run display mode, the execution clock). Every
//!   change to the results goes through [`ResultModel::update_results`], which re-applies the
//!   rules Vue enforces in watchers (the pane opens when a run starts, the default view when a run
//!   finishes with a summary but no table, `CA:762-791`).
//! - [`ResultPane`]: the view over a `ResultModel`. It owns one grid entity per `(run, result)`
//!   pair and drops it as soon as that pair leaves the model, so closing a run frees its rows.
//!
//! # Mounting it (Task 6)
//!
//! ```ignore
//! let model = cx.new(|_| ResultModel::new(auto_keep_default, RunDisplayMode::from_setting(&mode)));
//! let pane = cx.new(|cx| ResultPane::new(model.clone(), window, cx));
//! cx.subscribe(&pane, |this, _, event: &ResultPaneEvent, cx| match event { .. }).detach();
//! // results pane slot:   .child(pane.clone())          (renders nothing while hidden)
//! // editor area overlay: .children(result_pane::show_pill(&model, cx))   (inside a `relative` box)
//! // an execution:        model.update(cx, |m, cx| m.update_results(cx, |r| r.begin(..)))
//! //                      model.update(cx, |m, cx| m.update_results(cx, |r| r.finish(..)))
//! ```
//!
//! `ResultPaneEvent::Cancel` is the Stop button; `PreviewStatement` / `FocusStatement` carry the
//! statement's byte range for the editor (P2.8 draws the highlight); `ChangeTimeout` asks the
//! workspace to open the connection's Advanced tab.

mod header;
mod navigator;
pub mod query_edit;
mod view_options;
mod views;

use crate::workspace::metrics::{ds, ds_px};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use dbx_core::types::QueryMessage;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    canvas, div, prelude::*, svg, AnyElement, App, Bounds, Context, ElementId, Entity, EventEmitter, FocusHandle, Hsla,
    IntoElement, ListAlignment, ListState, Pixels, Render, Rgba, SharedString, Stateful, Subscription, Window,
};

pub use header::RunAction;
pub use navigator::{filter_items, next_list_index, ListMove};
pub use query_edit::QueryEditContext;
pub use view_options::{stepped_font_size, TABLE_FONT_SIZE_MAX, TABLE_FONT_SIZE_MIN};
pub use views::{is_connection_timeout_message, is_query_timeout_message, recovery_state, BatchRecovery, TimeoutKind};

use super::results::{
    default_view_for_result, OutputView, QueryResults, ResultSet, RunDisplayMode, SummaryItem, TabularItem,
};
use crate::explain::state::ExplainState;
use crate::explain::viewer::ExplainViewer;
use crate::grid::{CountProvider, DataGrid, DataGridEvent, FooterProps, GridSource, SortDir};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::settings::editor::EditorSettingsView;
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::context_menu::{ContextMenu, ContextMenuEvent};
use crate::workspace::title_bar::Toast;

/// `ContentArea.vue` result header `h-10`.
pub const HEADER_HEIGHT: f32 = 40.;
/// The view row `h-8` (`CA:1928`).
pub const VIEW_ROW_HEIGHT: f32 = 32.;
/// A header icon button: `h-6 w-7`.
pub const ICON_BUTTON_W: f32 = 28.;
pub const ICON_BUTTON_H: f32 = 24.;

/// Toast durations of `ContentArea.vue`.
pub const AUTO_KEEP_TOAST_MS: u64 = 2_500;
pub const MISSING_RUN_TOAST_MS: u64 = 4_000;
pub const COPIED_TOAST_MS: u64 = 2_000;

/// What the pane asks of its owner.
#[derive(Debug, Clone, PartialEq)]
pub enum ResultPaneEvent {
    /// Stop (`emit("cancel", tabId)`).
    Cancel,
    /// A chip was chosen: preview the statement that produced the result (`previewStatementRange`).
    PreviewStatement(Option<(usize, usize)>),
    /// Double click on a Summary row (`focusExecutionSummaryItem`).
    FocusStatement { from: usize, to: usize },
    /// Click on a Summary row (`previewExecutionSummaryItem`).
    PreviewSummaryStatement { from: usize, to: usize },
    /// "Change connection / query timeout": open the connection on its Advanced tab.
    ChangeTimeout { connection_id: String, kind: TimeoutKind },
    /// The pager asks for a page of set `index` of the displayed result (`emit("paginate", offset,
    /// limit)`): the query surface re-runs the statement and swaps the rows.
    Paginate { index: usize, offset: usize, limit: usize },
    /// The grid toolbar's Refresh (`emit("reload", ..., offset, limit, "refresh")`, `DG:4113`): the
    /// query surface re-runs the displayed set's page.
    Reload { offset: usize, limit: usize },
    /// Sort Database Ascending / Descending / Clear Sort on set `index` (`onSort` with mode
    /// `database`, `useDataGridActions.ts:394-`): the query surface re-runs the statement sorted.
    SortDatabase { index: usize, column: String, column_index: usize, direction: Option<SortDir> },
    /// A run whose rows are in the result cache was chosen (`setActiveResultRun` →
    /// `restoreResultRunPayload`, `QS:1679-1689`): the owner reads it, then selects it or toasts
    /// `tabs.missingResultRun`.
    LoadRun(u64),
    /// "Run query again" on a cached result that is missing (`reloadEvictedTab(id, { reexecuteOnMissing:
    /// true })`, `CA:2016-2020`).
    ReexecuteEvicted,
    /// A button of the batch recovery bar (`CA:1797-1816`, P2.8 Task 8).
    BatchRecovery(RecoveryAction),
}

/// What the pane derives from the results, worked out once per change of the results instead of on
/// every frame (Vue's computed refs).
struct Derived {
    /// Bumped on every change of the results (the Summary list re-measures its rows).
    generation: u64,
    /// `visibleResultItems`.
    items: Rc<Vec<TabularItem>>,
    /// `hasTabularResult`.
    has_tabular_result: bool,
    /// `executionSummaryItems(tab)`, built when the Summary view first asks for it.
    summary: RefCell<Option<Rc<Vec<SummaryItem>>>>,
}

impl Derived {
    fn of(results: &QueryResults, generation: u64) -> Self {
        let items = Rc::new(results.tabular_items());
        let active_has_columns =
            results.displayed().and_then(|displayed| displayed.active_set()).is_some_and(ResultSet::has_columns);
        Derived {
            generation,
            has_tabular_result: active_has_columns || !items.is_empty(),
            items,
            summary: RefCell::new(None),
        }
    }
}

/// The tab's results and the output state of the content area.
pub struct ResultModel {
    results: QueryResults,
    derived: Derived,
    view: OutputView,
    pane_open: bool,
    run_display_mode: RunDisplayMode,
    started_at: Option<Instant>,
    was_executing: bool,
    connection_id: Option<String>,
    /// The grids' `resolvedDatabaseType`: the tab connection's effective type (`DG:702`).
    db_type: Option<dbx_core::models::connection::DatabaseType>,
    auto_commit: bool,
    /// A page is being fetched (`gridPaginationBusy`): the pager's buttons are disabled.
    paging: bool,
    /// The editor holds SQL (`activeTab.sql?.trim()`): the missing-result view offers "Run query again".
    editor_has_sql: bool,
    /// `batch.recoveryDismissed`: the execution whose recovery bar Stop dismissed (P2.8 Task 8).
    recovery_dismissed: Option<String>,
    /// The tab's explain fields (R5); the surface runs it, the pane shows it.
    explain: ExplainState,
    /// Bumped by every [`Self::update_explain`]: the pane feeds its viewer when it changed.
    explain_revision: u64,
    /// `redisMonitorActive`: a MONITOR stream is live (the banner shows, the loading state does not).
    monitoring: bool,
}

/// The recovery bar's buttons (`CA:1797-1816`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryAction {
    /// `dismissBatchRecovery`.
    Stop,
    /// `resumeBatchExecution("retry")`.
    Retry,
    /// `resumeBatchExecution("skip")`.
    Skip,
    /// `resumeBatchExecution("skip-all")`: the rest continues past errors.
    SkipAll,
}

impl ResultModel {
    pub fn new(auto_keep_default: bool, run_display_mode: RunDisplayMode) -> Self {
        let results = QueryResults::new(auto_keep_default);
        Self {
            derived: Derived::of(&results, 0),
            results,
            view: OutputView::Result,
            pane_open: false,
            run_display_mode,
            started_at: None,
            was_executing: false,
            connection_id: None,
            db_type: None,
            auto_commit: true,
            paging: false,
            editor_has_sql: false,
            recovery_dismissed: None,
            explain: ExplainState::default(),
            explain_revision: 0,
            monitoring: false,
        }
    }

    /// `redisMonitorActive`.
    pub fn set_monitoring(&mut self, monitoring: bool, cx: &mut Context<Self>) {
        if self.monitoring != monitoring {
            self.monitoring = monitoring;
            cx.notify();
        }
    }

    pub fn monitoring(&self) -> bool {
        self.monitoring
    }

    /// `dismissBatchSqlRecovery`: the bar of the current batch hides.
    pub fn dismiss_recovery(&mut self, cx: &mut Context<Self>) {
        self.recovery_dismissed = self.results.batch().map(|batch| batch.execution_id.clone());
        cx.notify();
    }

    /// `batchSqlRecoveryState(tab)` with the dismissal applied.
    pub fn recovery(&self) -> Option<BatchRecovery> {
        let batch = self.results.batch();
        if batch.is_some_and(|batch| Some(&batch.execution_id) == self.recovery_dismissed.as_ref()) {
            return None;
        }
        recovery_state(batch, self.results.is_executing(), self.auto_commit)
    }

    /// Whether the editor holds SQL (set by the owner when the text changes).
    pub fn set_editor_has_sql(&mut self, has_sql: bool, cx: &mut Context<Self>) {
        if self.editor_has_sql != has_sql {
            self.editor_has_sql = has_sql;
            cx.notify();
        }
    }

    /// `activeTab.resultEvicted && activeTab.resultCacheState === 'missing'` (`CA:2016`).
    pub fn cache_missing(&self) -> bool {
        let cache = self.results.tab_cache();
        self.results.displayed().is_none()
            && cache.evicted
            && cache.state == Some(crate::query::results::ResultCacheState::Missing)
    }

    /// `(activeTab.lastExecutedSql ?? activeTab.sql)?.trim()` (`CA:2018`).
    pub fn can_reexecute(&self) -> bool {
        match self.results.last_executed_sql() {
            Some(sql) => !sql.trim().is_empty(),
            None => self.editor_has_sql,
        }
    }

    pub fn results(&self) -> &QueryResults {
        &self.results
    }

    /// Runs `f` on the results, then applies the watchers of `ContentArea.vue` and redraws.
    pub fn update_results<R>(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut QueryResults) -> R) -> R {
        let out = f(&mut self.results);
        self.derived = Derived::of(&self.results, self.derived.generation + 1);
        self.settle();
        cx.notify();
        out
    }

    /// Changes bookkeeping no view draws (a run's cache key): nothing is re-derived and nothing redraws.
    pub(crate) fn update_results_quietly<R>(&mut self, f: impl FnOnce(&mut QueryResults) -> R) -> R {
        f(&mut self.results)
    }

    /// Bumped by every change of the results.
    pub(crate) fn generation(&self) -> u64 {
        self.derived.generation
    }

    /// `visibleResultItems` (shared, not copied per frame).
    pub(crate) fn tabular_items(&self) -> Rc<Vec<TabularItem>> {
        self.derived.items.clone()
    }

    /// `executionSummaryItems(tab)`, built once per change of the results.
    pub(crate) fn summary(&self) -> Rc<Vec<SummaryItem>> {
        self.derived.summary.borrow_mut().get_or_insert_with(|| Rc::new(self.results.summary_items())).clone()
    }

    /// `CA:762-791`, re-applied after every change of the results and of the view (the watcher is
    /// keyed on `activeOutputView` too): a run opens the pane; a finished run with a summary but no
    /// table switches the view away from `result`.
    fn settle(&mut self) {
        let executing = self.results.is_executing();
        if executing {
            self.started_at.get_or_insert_with(Instant::now);
            if !self.was_executing {
                self.pane_open = true;
            }
        } else {
            self.started_at = None;
            if self.has_summary() && !self.has_tabular_result() && self.view == OutputView::Result {
                self.view = self
                    .results
                    .displayed()
                    .and_then(|displayed| displayed.active_set())
                    .map_or(OutputView::Summary, |set| default_view_for_result(&set.result));
            }
        }
        self.was_executing = executing;
    }

    pub fn view(&self) -> OutputView {
        self.view
    }

    /// Sets `activeOutputView`, then re-applies the watcher: asking for `result` over a run without a
    /// table lands on its default view (`selectResultRun` emits `result`, `CA:771-784` turns it into
    /// `defaultViewForResult` or `summary`).
    pub fn set_view(&mut self, view: OutputView, cx: &mut Context<Self>) {
        let before = self.view;
        self.view = view;
        self.settle();
        if self.view != before {
            cx.notify();
        }
    }

    pub fn pane_open(&self) -> bool {
        self.pane_open
    }

    pub fn set_pane_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.pane_open != open {
            self.pane_open = open;
            cx.notify();
        }
    }

    pub fn run_display_mode(&self) -> RunDisplayMode {
        self.run_display_mode
    }

    /// `resultRunDisplayMode` (the setting; the wrench popover that edits it is P2.5).
    pub fn set_run_display_mode(&mut self, mode: RunDisplayMode, cx: &mut Context<Self>) {
        if self.run_display_mode != mode {
            self.run_display_mode = mode;
            cx.notify();
        }
    }

    pub fn connection_id(&self) -> Option<&str> {
        self.connection_id.as_deref()
    }

    /// The connection of the tab, for the timeout actions of the error state.
    pub fn set_connection_id(&mut self, id: Option<String>) {
        self.connection_id = id;
    }

    pub fn db_type(&self) -> Option<dbx_core::models::connection::DatabaseType> {
        self.db_type
    }

    /// `effectiveDatabaseTypeForConnection` of the tab's connection; the grids read it.
    pub fn set_db_type(&mut self, db_type: Option<dbx_core::models::connection::DatabaseType>) {
        self.db_type = db_type;
    }

    /// `tab.autoCommit` (the recovery bar is hidden in a manual transaction).
    pub fn set_auto_commit(&mut self, auto_commit: bool, cx: &mut Context<Self>) {
        self.auto_commit = auto_commit;
        cx.notify();
    }

    /// Whether a page is on its way.
    pub fn is_paging(&self) -> bool {
        self.paging
    }

    pub fn set_paging(&mut self, paging: bool, cx: &mut Context<Self>) {
        if self.paging != paging {
            self.paging = paging;
            cx.notify();
        }
    }

    /// `hasQueryOutput` (`QO:6`): the results, or the explain half.
    pub fn has_query_output(&self) -> bool {
        self.results.has_query_output() || self.explain.has_output()
    }

    /// The tab's explain state (`explainPlan`, `explainError`, `isExplaining` ...).
    pub fn explain(&self) -> &ExplainState {
        &self.explain
    }

    /// Bumped by every [`Self::update_explain`].
    pub(crate) fn explain_revision(&self) -> u64 {
        self.explain_revision
    }

    /// Runs `f` on the explain state, then redraws. `explaining` turning on opens the pane
    /// (`CA:786-788`).
    pub fn update_explain(&mut self, f: impl FnOnce(&mut ExplainState), cx: &mut Context<Self>) {
        let was_explaining = self.explain.explaining;
        f(&mut self.explain);
        self.explain_revision += 1;
        if self.explain.explaining && !was_explaining {
            self.pane_open = true;
        }
        cx.notify();
    }

    /// `hasTabularResult` (`CA:566`).
    pub fn has_tabular_result(&self) -> bool {
        self.derived.has_tabular_result
    }

    /// `hasExecutionSummary` (`CA:563`). `executionSummaryItems` lists the batch items when the batch
    /// has any, else one item per displayed set, so it is non-empty exactly when one of them is.
    pub fn has_summary(&self) -> bool {
        let batch_items = self.results.batch().is_some_and(|batch| !batch.items.is_empty());
        let sets = self.results.displayed().is_some_and(|displayed| !displayed.sets.is_empty());
        batch_items || sets || self.results.is_executing()
    }

    /// `canShowResultOutput` (`CA:574`).
    pub fn can_show_result(&self) -> bool {
        self.has_tabular_result() || self.results.is_executing()
    }

    /// The messages of the displayed result (`resultMessageCount`).
    pub fn messages(&self) -> Vec<QueryMessage> {
        self.results
            .displayed()
            .and_then(|displayed| displayed.active_set())
            .map(|set| set.result.messages.clone())
            .unwrap_or_default()
    }

    pub fn message_count(&self) -> usize {
        self.results.displayed().and_then(|displayed| displayed.active_set()).map_or(0, |set| set.result.messages.len())
    }

    /// `canCancelQueryExecution`.
    pub fn can_cancel(&self) -> bool {
        self.results.is_executing() && self.results.execution_id().is_some() && !self.results.is_cancelling()
    }

    /// Milliseconds since the running execution started (`queryRunningElapsed`).
    pub fn elapsed_ms(&self) -> Option<u128> {
        self.started_at.map(|started| started.elapsed().as_millis())
    }

    /// Test seam: pretend the execution started `ago` earlier.
    #[cfg(test)]
    pub(crate) fn backdate_start(&mut self, ago: Duration) {
        self.started_at = Instant::now().checked_sub(ago);
    }
}

/// `formatElapsedSeconds`: seconds with two decimals.
pub fn format_elapsed_seconds(ms: u128) -> String {
    format!("{:.2}", ms as f64 / 1000.)
}

/// `shortcutModifier` (`CA:428`): `Cmd` on macOS, `Ctrl` elsewhere.
pub fn shortcut_modifier() -> &'static str {
    if cfg!(target_os = "macos") {
        "Cmd"
    } else {
        "Ctrl"
    }
}

/// Top row of a grid (scroll offset over the row height), once a frame has applied any pending
/// scroll.
fn grid_scroll_top(grid: &Entity<DataGrid>, cx: &App) -> Option<usize> {
    let handle = &grid.read(cx).table().read(cx).vertical_scroll_handle;
    let state = handle.0.borrow();
    // Design px (R1), as the grid's rows.
    let offset = -f32::from(state.base_handle.offset().y) / crate::workspace::metrics::rem_scale(cx);

    state.deferred_scroll_to_item.is_none().then(|| (offset / crate::grid::GRID_ROW_HEIGHT).round().max(0.) as usize)
}

/// Which grid a result set renders in: `(run id or None for the current result, index in the group)`.
pub type GridKey = (Option<u64>, usize);

/// The `DataGrid` props of one result set (`CA:1880-1925`).
fn grid_source(
    active: &ActiveSet,
    db_type: Option<dbx_core::models::connection::DatabaseType>,
    cx: &App,
) -> GridSource {
    let set = &active.set;
    let page = set.page.as_ref();
    GridSource {
        db_type,
        page_offset: page.map_or(0, |page| page.offset),
        // `pageSize`: the page limit, else the setting.
        page_size: page.map_or_else(|| crate::grid::current_grid_settings(cx).page_size, |page| page.limit),
        // `allRowsLoaded = isResultsContext && pageLimit === undefined` (`DG:3000`).
        all_rows_loaded: !active.page_limit_set,
        sql: set.source_statement.clone().unwrap_or_default(),
        revision: active.revision,
        ..GridSource::new(set.result.clone())
    }
}

/// One run as the header needs it (`resultRunItems`).
#[derive(Clone)]
pub(crate) struct RunInfo {
    pub id: u64,
    pub title: String,
    pub sequence: u32,
    pub active: bool,
    pub pinned: bool,
}

impl RunInfo {
    /// `run.title || t("tabs.runN", { n: run.sequence })`.
    pub(crate) fn label(&self, cx: &App) -> SharedString {
        if self.title.is_empty() {
            t_args(cx, "tabs.runN", &[("n", &self.sequence.to_string())])
        } else {
            self.title.clone().into()
        }
    }
}

/// Everything one frame reads from the model, copied out so the render can create entities.
pub(crate) struct Snapshot {
    pub view: OutputView,
    pub has_output: bool,
    pub has_result: bool,
    pub executing: bool,
    /// `isActiveResultLoading` (`CA:519`): executing, and not a live MONITOR stream.
    pub loading: bool,
    pub monitoring: bool,
    pub cancelling: bool,
    pub can_cancel: bool,
    pub auto_keep: bool,
    pub can_close: bool,
    pub runs: Vec<RunInfo>,
    pub display_mode: RunDisplayMode,
    pub items: Rc<Vec<TabularItem>>,
    pub active_index: usize,
    /// `hasTabularResult`.
    pub has_tabular_result: bool,
    pub can_show_result: bool,
    pub can_show_summary: bool,
    pub can_show_messages: bool,
    /// `canShowExplainOutput` (`CA:575`).
    pub can_show_explain: bool,
    /// `resultMessageCount`; the messages themselves are the active set's (`active.set.result.messages`).
    pub message_count: usize,
    /// `executionSummaryItems`, filled only while the Summary view shows (it is the costly one).
    pub summary: Rc<Vec<SummaryItem>>,
    /// Which change of the results `summary` belongs to.
    pub generation: u64,
    /// `(completed, total)` of `batchSqlExecution` (the Summary progress).
    pub batch: Option<(usize, usize)>,
    pub recovery: Option<BatchRecovery>,
    pub active: Option<ActiveSet>,
    pub elapsed_ms: Option<u128>,
    pub connection_id: Option<String>,
    /// A page is being fetched.
    pub paging: bool,
    /// The evicted result could not be read back (`CA:2016`).
    pub cache_missing: bool,
    /// "Run query again" shows (`CA:2018`).
    pub can_reexecute: bool,
}

pub(crate) struct ActiveSet {
    pub key: GridKey,
    pub set: ResultSet,
    pub page_limit_set: bool,
    /// `resultTotalRowCount` (the displayed result's for a single set, the set's own page total in
    /// a batch).
    pub total_rows: Option<usize>,
    /// `resultTotalRowCountLoading`.
    pub total_loading: bool,
    /// `resultCountSql` is set: the grid gets `countTotalRows`.
    pub can_count: bool,
    /// `resultGridRevision`.
    pub revision: u64,
}

impl Snapshot {
    fn take(model: &ResultModel) -> Self {
        let results = &model.results;
        let displayed = results.displayed();
        let active = displayed.and_then(|displayed| {
            let set = displayed.active_set()?.clone();
            // A set that is one page of its statement (also in a batch, where the displayed result
            // has no page limit of its own) is exact, never "truncated".
            let page_limit_set = displayed.page_limit.is_some() || set.page.is_some();
            let single = displayed.sets.len() == 1;
            let page_total = set.page.as_ref().and_then(|page| page.total);
            let total_rows = if single { displayed.total_rows.or(page_total) } else { page_total };
            Some(ActiveSet {
                key: (results.active_run(), displayed.active),
                page_limit_set,
                total_rows,
                total_loading: single && displayed.total_loading,
                // `resultCountSql` belongs to a single result (`QS:6702`); a batch has none.
                can_count: single && displayed.count_sql.is_some() && set.page.is_some(),
                revision: displayed.revision,
                set,
            })
        });
        let runs: Vec<RunInfo> = results
            .runs()
            .iter()
            .map(|run| RunInfo {
                id: run.id,
                title: run.title.clone(),
                sequence: run.sequence,
                active: results.active_run() == Some(run.id),
                pinned: run.pinned,
            })
            .collect();
        let message_count = model.message_count();
        let executing = results.is_executing();
        let batch = results.batch();
        let recovery = model.recovery();
        let summary = if model.view == OutputView::Summary { model.summary() } else { Rc::default() };
        Snapshot {
            view: model.view,
            has_output: model.has_query_output(),
            has_result: displayed.is_some(),
            executing,
            loading: executing && !model.monitoring,
            monitoring: model.monitoring,
            cancelling: results.is_cancelling(),
            can_cancel: model.can_cancel(),
            auto_keep: results.auto_keep(),
            can_close: results.can_close_result(),
            runs,
            display_mode: model.run_display_mode,
            items: model.tabular_items(),
            active_index: displayed.map_or(0, |displayed| displayed.active),
            has_tabular_result: model.has_tabular_result(),
            can_show_result: model.can_show_result(),
            can_show_summary: model.has_summary(),
            can_show_messages: message_count > 0,
            can_show_explain: model.explain.can_show(),
            message_count,
            summary,
            generation: model.generation(),
            batch: batch.map(|batch| (batch.completed, batch.total)),
            recovery,
            active,
            elapsed_ms: model.elapsed_ms(),
            connection_id: model.connection_id.clone(),
            paging: model.paging,
            cache_missing: model.cache_missing(),
            can_reexecute: model.can_reexecute(),
        }
    }
}

/// The floating "show results" pill of the shared result surface (`SqlEditorWorkspace.vue:317-328`). Put it in a `relative` container over the
/// editor; it is `None` unless there is output and the pane is hidden.
pub fn show_pill(model: &Entity<ResultModel>, cx: &App) -> Option<AnyElement> {
    let state = model.read(cx);
    if !state.has_query_output() || state.pane_open {
        return None;
    }
    let theme = DbxTheme::get(cx);
    let model = model.clone();
    let pill = views::vue_button_custom_hover("result-show-pane", Variant::Secondary, true, &theme)
        .debug_selector(|| "result-show-pane".into())
        .absolute()
        .bottom(ds(12.))
        .right(ds(12.))
        .h(ds(28.))
        .gap(ds(6.))
        .px(ds(12.))
        .rounded_full()
        .border_color(theme.border)
        .bg(with_opacity(theme.background, 0.95))
        .text_color(theme.foreground)
        .text_xs()
        .shadow_lg()
        .hover(|style| style.bg(theme.accent))
        .on_click(move |_, _, cx| model.update(cx, |model, cx| model.set_pane_open(true, cx)))
        // The shared result surface's pill is text only (`SqlEditorWorkspace.vue:317-328`).
        .child(t(cx, "editor.showResultsPane"));
    Some(pill.into_any_element())
}

/// Button looks of `components/ui/button` that the pane uses.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Variant {
    Default,
    Outline,
    Secondary,
    Ghost,
}

pub(crate) fn icon(name: IconName, size: f32, color: impl Into<Hsla>) -> gpui_kit::Svg {
    svg().path(name.path()).size(ds(size)).flex_shrink_0().text_color(color)
}

/// A rotating `Loader2`.
pub(crate) fn spinner(id: impl Into<SharedString>, size: f32, color: impl Into<Hsla>) -> impl IntoElement {
    use gpui_kit::{percentage, Animation, AnimationExt as _, Transformation};
    div().flex_shrink_0().child(
        svg().path(IconName::LoaderCircle.path()).size(ds(size)).text_color(color).with_animation(
            ElementId::from(id.into()),
            Animation::new(Duration::from_secs(1)).repeat(),
            |svg, delta| svg.with_transformation(Transformation::rotate(percentage(delta))),
        ),
    )
}

/// Records where an element was laid out, for the popovers that anchor to it.
pub(crate) fn bounds_probe(cell: &Rc<Cell<Bounds<Pixels>>>) -> impl IntoElement {
    let cell = cell.clone();
    canvas(move |bounds, _, _| cell.set(bounds), |_, _, _, _| {}).absolute().size_full()
}

/// The pane view.
pub struct ResultPane {
    model: Entity<ResultModel>,
    grids: HashMap<GridKey, Entity<DataGrid>>,
    /// The event subscription of each grid, pruned with it.
    grid_subscriptions: HashMap<GridKey, Subscription>,
    run_focus: HashMap<u64, FocusHandle>,
    run_menu: Entity<ContextMenu<RunAction>>,
    nav: navigator::NavigatorState,
    run_list: header::RunListState,
    /// The wrench popover (`grid.viewOptions`).
    view_options: view_options::ViewOptionsState,
    view_row_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// The virtualised Summary rows and the change of the results they were measured for.
    summary_list: ListState,
    summary_generation: Option<u64>,
    /// The run the header was last drawn for (`activeResultRunId`): the navigator is keyed on it.
    last_active_run: Option<u64>,
    /// `countTotalRows` (`() => queryStore.countTabResultRows(tab.id)`, `CA:1924`), set by the owner.
    count_handler: Option<CountProvider>,
    /// The tab the results run on, for their editability (P2.6 Task 5), set by the owner.
    edit_context: Option<QueryEditContext>,
    /// The latest editability analysis per grid: an older run's patch is dropped.
    edit_runs: HashMap<GridKey, u64>,
    next_edit_run: u64,
    /// What an editable result saves with (P2.6 Task 6), set by the owner.
    save_binding: Option<crate::grid::edit::save::SaveBinding>,
    /// The id of the tab the results belong to (P2.7): the grids' `width_cache_key`.
    tab_id: Option<String>,
    /// The explain plan viewer (P4.1), fed on every change of the model's explain state.
    explain_viewer: Entity<ExplainViewer>,
    /// The `explain_revision` the viewer was last fed.
    explain_seen: u64,
    /// The output view the last model change left (see `remount_explain_on_return`).
    shown_view: OutputView,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ResultPaneEvent> for ResultPane {}

/// `resultGridColumnWidthCacheKey` (`tabPresentation.ts:388-390`): one width cache per tab and
/// result index, so column widths survive switching tabs and grid rebuilds.
pub fn result_width_cache_key(tab_id: &str, result_index: usize) -> String {
    format!("result-column-width-{tab_id}-{result_index}")
}

impl ResultPane {
    pub fn new(model: Entity<ResultModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let run_menu = cx.new(|_| ContextMenu::new());
        let nav = navigator::NavigatorState::new(window, cx);
        let subscriptions = vec![
            // The grids are dropped as soon as their result leaves the model, also while the pane is
            // not drawn (hidden, or no output): a cleared run must not keep its rows alive.
            cx.observe_in(&model, window, |this, model, window, cx| {
                this.prune_grids(model.read(cx).results(), cx);
                this.close_orphaned_popovers(window, cx);
                this.feed_explain_viewer(window, cx);
                this.remount_explain_on_return(cx);
                cx.notify();
            }),
            // The View options write the shared settings: every pane follows `resultRunDisplayMode`
            // (Vue reads it from the one store) and the open popover shows the new values.
            cx.observe_global::<EditorSettingsView>(|this, cx| {
                let mode =
                    RunDisplayMode::from_setting(&crate::grid::current_grid_settings(cx).result_run_display_mode);
                this.model.update(cx, |model, cx| model.set_run_display_mode(mode, cx));
                cx.notify();
            }),
            cx.subscribe(&run_menu, |this, _, event: &ContextMenuEvent<RunAction>, cx| {
                if let ContextMenuEvent::Activated(action) = event {
                    this.run_action(action.clone(), cx);
                }
            }),
        ];
        let last_active_run = model.read(cx).results().active_run();
        let shown_view = model.read(cx).view();
        let explain_viewer = cx.new(|cx| ExplainViewer::new(window, cx));
        let mut pane = Self {
            model,
            grids: HashMap::new(),
            grid_subscriptions: HashMap::new(),
            run_focus: HashMap::new(),
            run_menu,
            nav,
            run_list: header::RunListState::default(),
            view_options: view_options::ViewOptionsState::default(),
            view_row_bounds: Rc::default(),
            summary_list: ListState::new(0, ListAlignment::Top, ds_px(600., window)),
            summary_generation: None,
            last_active_run,
            count_handler: None,
            edit_context: None,
            edit_runs: HashMap::new(),
            next_edit_run: 0,
            save_binding: None,
            tab_id: None,
            explain_viewer,
            explain_seen: u64::MAX,
            shown_view,
            _subscriptions: subscriptions,
        };
        pane.feed_explain_viewer(window, cx);
        pane
    }

    /// Hands the viewer the model's explain state whenever it changed (every `ExplainState` change,
    /// including `explaining` flipping).
    fn feed_explain_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (revision, state) = {
            let model = self.model.read(cx);
            (model.explain_revision(), model.explain().clone())
        };
        if revision == self.explain_seen {
            return;
        }
        self.explain_seen = revision;
        self.explain_viewer.update(cx, |viewer, cx| viewer.set_state(&state, window, cx));
    }

    /// `v-if="activeOutputView === 'explain'"` (`CA:1760`): coming back to the Explain view mounts a fresh
    /// viewer in Vue, so the entity here starts over too.
    fn remount_explain_on_return(&mut self, cx: &mut Context<Self>) {
        let view = self.model.read(cx).view();
        if view == OutputView::Explain && self.shown_view != OutputView::Explain {
            self.explain_viewer.update(cx, |viewer, cx| viewer.mount(cx));
        }
        self.shown_view = view;
    }

    /// The explain plan viewer this pane hosts (tests read it).
    pub fn explain_viewer(&self) -> &Entity<ExplainViewer> {
        &self.explain_viewer
    }

    pub fn model(&self) -> &Entity<ResultModel> {
        &self.model
    }

    /// The owning tab's id (P2.7): grids built from now on get its width cache key.
    pub fn set_tab_id(&mut self, tab_id: Option<String>) {
        self.tab_id = tab_id;
    }

    fn width_cache_key(&self, active: &ActiveSet) -> Option<String> {
        self.tab_id.as_deref().map(|tab_id| result_width_cache_key(tab_id, active.key.1))
    }

    /// The tab's connection and target, for `resolveEditableSourceMetadataTarget`. Without it the
    /// results stay read-only without a reason.
    pub fn set_edit_context(&mut self, context: Option<QueryEditContext>) {
        self.edit_context = context;
    }

    /// The executor and the tab's manual transaction an editable result saves with
    /// (`:manual-transaction-session-id="activeTab.txnSessionId"`, `CA:1909`). Every grid gets it.
    pub fn set_save_binding(&mut self, binding: Option<crate::grid::edit::save::SaveBinding>, cx: &mut App) {
        self.save_binding = binding;
        for grid in self.grids.values() {
            let binding = self.save_binding.clone();
            grid.update(cx, |grid, _| grid.set_save_binding(binding));
        }
    }

    /// `analyzeQueryMetadataInBackground` (`QS:5434-5454`) for the rows grid `key` shows: the
    /// analysis and the metadata patch run off the foreground; the answer lands only when it is
    /// the latest run of that grid and the grid still shows these rows.
    fn analyze_editability(
        &mut self,
        key: GridKey,
        grid: &Entity<DataGrid>,
        active: &ActiveSet,
        cx: &mut Context<Self>,
    ) {
        self.next_edit_run += 1;
        let run = self.next_edit_run;
        self.edit_runs.insert(key, run);
        let set = &active.set;
        if set.is_error || set.result.columns.is_empty() {
            return;
        }
        let (Some(sql), Some(context)) = (set.source_statement.clone(), self.edit_context.clone()) else { return };
        let Some(services) = cx.try_global::<crate::services::Services>().cloned() else { return };
        let cache = cx.default_global::<crate::table_data::TableMetaCache>().clone();
        let quote_services = services.clone();
        let loader: query_edit::MetaLoader = std::sync::Arc::new(move |request| {
            let answer = cache.load(&services, request);
            Box::pin(async move { answer.await.map(|(meta, _)| meta) })
        });
        let db = self.model.read(cx).db_type();
        let columns = set.result.columns.clone();
        // A weak handle: the analysis never keeps the rows alive.
        let rows = std::sync::Arc::downgrade(&set.result);
        let grid = grid.downgrade();
        cx.spawn(async move |this, cx| {
            let patch = query_edit::query_edit_patch(sql, columns.clone(), db, context.clone(), loader).await;
            // The save target quotes like the connection (`UE:1528`); the query ran, so the
            // connection is open and its quote can be asked (Vue holds it since `connect`). Also
            // asked for a read-only result: its streamed export reads the remembered answer.
            let mut context = context;
            context.identifier_quote =
                crate::connections::identifier_quote::resolve_identifier_quote(quote_services, context.config.clone())
                    .await;
            let _ = this.update(cx, |this, cx| {
                if this.edit_runs.get(&key) != Some(&run) {
                    return;
                }
                let Some(grid) = grid.upgrade() else { return };
                let shown = grid.read(cx).result().clone();
                if !rows.upgrade().is_some_and(|rows| std::sync::Arc::ptr_eq(&rows, &shown)) {
                    return;
                }
                let target = query_edit::edit_target(&patch, &columns, db, &context);
                grid.update(cx, |grid, cx| {
                    grid.set_edit(target, patch.editability_reason, patch.header_meta.clone(), cx)
                });
            });
        })
        .detach();
    }

    /// The count the grid footer runs for a result with a `count_sql` (the query surface's
    /// `count_total_rows`). Without one the footer offers no count.
    pub fn set_count_handler(&mut self, handler: Option<CountProvider>) {
        self.count_handler = handler;
    }

    /// The Export menu's props of `active` (`connectionId`, `database`, `queryResultExportRequest`,
    /// `hasCompleteLocalResult`, `allExportResults`, `CA:1920-1935`): ids, names and SQL only.
    fn export_setup(&self, active: &ActiveSet, cx: &App) -> Option<std::sync::Arc<crate::grid::export::ExportSetup>> {
        use crate::grid::export::{ExportQuery, ExportSetup, ExportSheet};
        let model = self.model.read(cx);
        let page = active.set.page.as_ref()?;
        let target = &page.target;
        let results = model.results();
        let displayed = match active.key.0 {
            Some(id) => results.runs().iter().find(|run| run.id == id).map(|run| &run.displayed),
            None => results.displayed(),
        };
        let mut numbered = 0;
        let all_results = displayed
            .map(|displayed| {
                displayed
                    .sets
                    .iter()
                    .filter(|set| !set.is_error && !set.result.columns.is_empty())
                    .map(|set| {
                        numbered += 1;
                        ExportSheet {
                            name: set.source_label.clone().unwrap_or_else(|| format!("Result {numbered}")),
                            result: set.result.clone(),
                            sql: set.source_statement.clone().unwrap_or_default(),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        let result = &active.set.result;
        let config = self.edit_context.as_ref().and_then(|context| context.config.as_ref());
        Some(std::sync::Arc::new(ExportSetup {
            connection_id: target.connection_id.clone(),
            // `dataTabExecutionDatabase(conn, location.database, location.catalog)` (`queryStore.ts:7914`).
            database: match config {
                Some(config) => {
                    crate::query::executor::execution_database(config, &target.database, target.catalog.as_deref())
                }
                None => target.database.clone(),
            },
            schema: target.schema.clone(),
            catalog: target.catalog.clone(),
            db_type: model.db_type(),
            // `connStore.connectionIdentifierQuote(location.connectionId)` (`queryStore.ts:7939`).
            identifier_quote: crate::connections::identifier_quote::connection_identifier_quote(config),
            // `usesAgentCursorForQuery(conn?.db_type, conn?.driver_profile)` (`queryStore.ts:7903`).
            use_agent_cursor: crate::grid::export::uses_agent_cursor_for_query(
                config.map(|config| &config.db_type),
                config.and_then(|config| config.driver_profile.as_deref()),
            ),
            file_base_name: active.set.source_label.clone(),
            table: None,
            query: Some(ExportQuery {
                statement: page.statement.clone(),
                base_sql: page.statement.clone(),
                setup_sql: Vec::new(),
                session_prefix: "gpui-export".to_string(),
            }),
            // `hasCompleteLocalResult`: ran unpaged, not truncated, nothing further.
            complete_local: !active.page_limit_set && !result.truncated && !result.has_more,
            total_rows: active.total_rows.map(|total| total as u64),
            result_label: active.set.source_label.clone(),
            all_results,
            full_result: None,
        }))
    }

    /// The footer props of `active` (`CA:1920-1935`).
    fn footer_props(&self, snap: &Snapshot, active: &ActiveSet) -> FooterProps {
        FooterProps {
            revision: active.revision,
            total_rows: active.total_rows.map(|total| total as u64),
            total_loading: active.total_loading,
            count: self.count_handler.clone().filter(|_| active.can_count),
            has_page: active.set.page.is_some(),
            all_results: snap.items.len() > 1,
            ..FooterProps::default()
        }
    }

    /// The "All results" popover and the run list close with their trigger, and the navigator starts
    /// over when another run shows (Vue unmounts the dropdown and re-keys `ResultSetNavigator` on
    /// `${tab.id}:${activeResultRunId}`, `CA:1481`).
    fn close_orphaned_popovers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (items, has_runs, list_mode, active_run) = {
            let model = self.model.read(cx);
            let results = model.results();
            (
                model.tabular_items().len(),
                !results.runs().is_empty(),
                model.run_display_mode() == RunDisplayMode::List,
                results.active_run(),
            )
        };
        let run_changed = active_run != self.last_active_run;
        self.last_active_run = active_run;
        if self.nav.open && (items <= 1 || run_changed) {
            self.set_all_results_open(false, window, cx);
        } else if run_changed {
            self.nav.focused = None;
        }
        if self.run_list.open && !(has_runs && list_mode) {
            self.run_list.open = false;
        }
    }

    /// Drops the grids of `(run, index)` pairs that no longer exist, and the focus handles of
    /// removed runs. This is what frees a closed run's rows (the Foundation property). A grid that
    /// is not the set on show and still holds the rows of a replaced result is dropped too: a
    /// refreshed group would otherwise keep every old page alive behind its hidden sets (the set
    /// gets a new grid when it is shown again; the shown set keeps its grid and its column state).
    pub fn prune_grids(&mut self, results: &QueryResults, cx: &App) {
        let live = |key: &GridKey, grid: Option<&Entity<DataGrid>>| -> bool {
            let (run, index) = *key;
            let displayed = match run {
                Some(id) => results.runs().iter().find(|r| r.id == id).map(|r| &r.displayed),
                None => results.active_run().is_none().then(|| results.displayed()).flatten(),
            };
            let Some(displayed) = displayed else { return false };
            let Some(set) = displayed.sets.get(index) else { return false };
            match grid {
                Some(grid) => index == displayed.active || std::sync::Arc::ptr_eq(grid.read(cx).result(), &set.result),
                None => true,
            }
        };
        self.grids.retain(|key, grid| live(key, Some(grid)));
        let kept: Vec<GridKey> = self.grids.keys().copied().collect();
        self.grid_subscriptions.retain(|key, _| kept.contains(key));
        self.edit_runs.retain(|key, _| live(key, None));
        self.run_focus.retain(|id, _| results.runs().iter().any(|run| run.id == *id));
    }

    /// The grid entity for `active`, built on first use. A refreshed run or a new page swaps the
    /// `Arc`: the same grid takes the new rows (`DataGrid::set_source`), so the old rows are freed
    /// and the column state stays, as Vue's mounted `DataGrid` does.
    fn grid_for(&mut self, active: &ActiveSet, window: &mut Window, cx: &mut Context<Self>) -> Entity<DataGrid> {
        let key = active.key;
        if let Some(grid) = self.grids.get(&key).cloned() {
            if !std::sync::Arc::ptr_eq(grid.read(cx).result(), &active.set.result) {
                let mut source = grid_source(active, self.model.read(cx).db_type(), cx);
                source.layout_scope = Some(self.layout_scope(active, cx));
                source.width_cache_key = self.width_cache_key(active);
                grid.update(cx, |grid, cx| grid.set_source(source, cx));
                self.analyze_editability(key, &grid, active, cx);
            }
            return grid;
        }
        let mut source = grid_source(active, self.model.read(cx).db_type(), cx);
        source.layout_scope = Some(self.layout_scope(active, cx));
        source.width_cache_key = self.width_cache_key(active);
        let binding = self.save_binding.clone();
        let grid = cx.new(|cx| {
            let mut grid = DataGrid::new(source, window, cx);
            grid.set_save_binding(binding);
            grid
        });
        self.analyze_editability(key, &grid, active, cx);
        let index = key.1;
        let subscription = cx.subscribe(&grid, move |this, emitter, event: &DataGridEvent, cx| match event {
            DataGridEvent::Paginate { offset, limit } => {
                cx.emit(ResultPaneEvent::Paginate { index, offset: *offset, limit: *limit })
            }
            DataGridEvent::SelectView(view) => this.select_view(*view, cx),
            // Only the grid on screen reloads (Vue unmounts the others, which stops their timers).
            DataGridEvent::Reload { offset, limit } => {
                if this.grid_is_displayed(emitter.entity_id(), cx) {
                    cx.emit(ResultPaneEvent::Reload { offset: *offset, limit: *limit })
                }
            }
            // The footer counts through `count_handler` (its answer goes back to the grid).
            // The structure shortcut is the table-data grid's alone (`context == "table-data"`).
            DataGridEvent::CountTotalRows
            | DataGridEvent::PendingChanged { .. }
            | DataGridEvent::EditTableStructure => {}
            DataGridEvent::SortDatabase { column, column_index, direction } => cx.emit(ResultPaneEvent::SortDatabase {
                index,
                column: column.clone(),
                column_index: *column_index,
                direction: *direction,
            }),
            // Query results have no WHERE / ORDER BY inputs (`canShowWhereSearch` is false).
            DataGridEvent::ApplyConditions { .. } => {}
        });
        self.grids.insert(key, grid.clone());
        self.grid_subscriptions.insert(key, subscription);
        grid
    }

    /// `dataGridColumnLayoutScopeKey` of a query result (`DG:1892-1905`): connection, database,
    /// schema, context and the statement, plus the column names.
    fn layout_scope(&self, active: &ActiveSet, cx: &App) -> String {
        let set = &active.set;
        let target = set.page.as_ref().map(|page| &page.target);
        let sql = set.source_statement.clone().unwrap_or_default();
        let model = self.model.read(cx);
        crate::grid::scope_key(&crate::grid::LayoutScope {
            connection_id: target.map(|t| t.connection_id.as_str()).or(model.connection_id()).unwrap_or(""),
            database: target.map_or("", |t| t.database.as_str()),
            schema: target.and_then(|t| t.schema.as_deref()).unwrap_or(""),
            context: "results",
            table_schema: "",
            table_name: "",
            sql: &sql,
            columns: &set.result.columns,
            source_columns: &[],
        })
    }

    /// Whether `grid` is the one the pane shows now: the active set of the displayed result, in the
    /// Result view of an open pane.
    fn grid_is_displayed(&self, grid: gpui_kit::EntityId, cx: &App) -> bool {
        let model = self.model.read(cx);
        model.pane_open()
            && model.view() == OutputView::Result
            && self.active_grid(cx).is_some_and(|(active, _)| active.entity_id() == grid)
    }

    /// How many grids are alive (tests).
    pub fn grid_count(&self) -> usize {
        self.grids.len()
    }

    pub fn has_grid(&self, key: GridKey) -> bool {
        self.grids.contains_key(&key)
    }

    /// The mounted grid of the active result and its row count (`None` until a frame built it).
    fn active_grid(&self, cx: &App) -> Option<(Entity<DataGrid>, usize)> {
        let results = self.model.read(cx).results();
        let displayed = results.displayed()?;
        let rows = displayed.active_set()?.result.rows.len();
        let grid = self.grids.get(&(results.active_run(), displayed.active))?;
        Some((grid.clone(), rows))
    }

    /// The mounted grid of the active result (tests drive its footer).
    pub fn active_grid_entity(&self, cx: &App) -> Option<Entity<DataGrid>> {
        self.active_grid(cx).map(|(grid, _)| grid)
    }

    /// Whether a frame has built the grid of the active result.
    pub fn active_grid_mounted(&self, cx: &App) -> bool {
        self.active_grid(cx).is_some()
    }

    /// Scrolls the mounted grid of the active result so its middle row is at the top (applied on the
    /// next frame). `false` when that grid is not mounted. The memory scenario uses it.
    pub fn scroll_active_grid_to_middle(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((grid, rows)) = self.active_grid(cx) else { return false };
        grid.update(cx, |grid, cx| grid.scroll_to_row(rows / 2, cx));
        true
    }

    /// The active grid's top row once a frame has applied any pending scroll (`None` while
    /// unmounted or a scroll is still pending).
    pub fn active_grid_scroll_top(&self, cx: &App) -> Option<usize> {
        let (grid, _) = self.active_grid(cx)?;
        grid_scroll_top(&grid, cx)
    }

    /// (grids mounted, mounted grids whose top row, applied by a frame, is the middle row (+-1)).
    pub fn grid_scroll_state(&self, cx: &App) -> (usize, usize) {
        let mut scrolled = 0;
        for grid in self.grids.values() {
            let rows = grid.read(cx).result().rows.len();
            let middle = rows / 2;
            let top = grid_scroll_top(grid, cx);
            scrolled += top.is_some_and(|top| middle > 0 && top.abs_diff(middle) <= 1) as usize;
        }
        (self.grids.len(), scrolled)
    }

    // ---- actions shared by the header and the views ----

    /// `toggleResultAutoSave`: flips auto-keep and toasts `tabs.autoKeepResults{Enabled,Disabled}`.
    pub fn toggle_auto_keep(&mut self, cx: &mut Context<Self>) {
        let enabled = self.model.update(cx, |model, cx| model.update_results(cx, |results| results.toggle_auto_keep()));
        let key = if enabled { "tabs.autoKeepResultsEnabled" } else { "tabs.autoKeepResultsDisabled" };
        Toast::show(t(cx, key), Duration::from_millis(AUTO_KEEP_TOAST_MS), cx);
    }

    /// `closeCurrentQueryResult`: close, then the view goes back to `result`.
    pub fn close_result(&mut self, cx: &mut Context<Self>) {
        let closed = self.model.update(cx, |model, cx| model.update_results(cx, |results| results.close_result()));
        if closed {
            self.model.update(cx, |model, cx| model.set_view(OutputView::Result, cx));
        }
    }

    /// `selectResultRun`: activates a run and shows `result`; a missing run toasts. A run whose rows are in
    /// the result cache is read first (`restoreResultRunPayload`): the owner loads it and selects it, or
    /// toasts when the cache has no usable row (P2.7 Task 7).
    pub fn select_run(&mut self, id: u64, cx: &mut Context<Self>) -> bool {
        let cached = self.model.read(cx).results.runs().iter().any(|run| run.id == id && !run.loaded);
        if cached {
            cx.emit(ResultPaneEvent::LoadRun(id));
            return true;
        }
        let found = self.model.update(cx, |model, cx| model.update_results(cx, |results| results.select_run(id)));
        if !found {
            Toast::show(t(cx, "tabs.missingResultRun"), Duration::from_millis(MISSING_RUN_TOAST_MS), cx);
            return false;
        }
        self.model.update(cx, |model, cx| model.set_view(OutputView::Result, cx));
        true
    }

    /// `removeResultRun`.
    pub fn remove_run(&mut self, id: u64, cx: &mut Context<Self>) {
        let was_active = self.model.read(cx).results.active_run() == Some(id);
        let removed = self.model.update(cx, |model, cx| model.update_results(cx, |results| results.remove_run(id)));
        if removed && was_active {
            self.model.update(cx, |model, cx| model.set_view(OutputView::Result, cx));
        }
    }

    /// `handleHideResultsPane`.
    pub fn hide_pane(&mut self, cx: &mut Context<Self>) {
        self.model.update(cx, |model, cx| model.set_pane_open(false, cx));
    }

    /// Selecting a view button (`selectView`); a view that is already active does nothing.
    pub fn select_view(&mut self, view: OutputView, cx: &mut Context<Self>) {
        self.model.update(cx, |model, cx| model.set_view(view, cx));
    }

    /// `selectResultItem`: activate result `index`, show `result`, ask the editor to preview its statement.
    pub fn select_result_item(&mut self, index: usize, cx: &mut Context<Self>) {
        self.model.update(cx, |model, cx| {
            model.update_results(cx, |results| results.select_result(index));
            model.set_view(OutputView::Result, cx);
        });
        let range = self.model.read(cx).results.displayed().and_then(|displayed| {
            let set = displayed.sets.get(index)?;
            Some((set.source_from?, set.source_to?))
        });
        cx.emit(ResultPaneEvent::PreviewStatement(range));
    }

    /// The Stop button.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.model.read(cx).can_cancel() {
            cx.emit(ResultPaneEvent::Cancel);
        }
    }
}

impl Render for ResultPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.clone();
        let (snap, open) = {
            let state = model.read(cx);
            (Snapshot::take(state), state.pane_open)
        };
        if !open {
            // Hidden: only the pill (mounted by the owner via `show_pill`) remains.
            self.prune_grids(model.read(cx).results(), cx);
            return div().into_any_element();
        }
        self.prune_grids(model.read(cx).results(), cx);
        let theme = DbxTheme::get(cx);
        if snap.loading && snap.active.is_none() && snap.view == OutputView::Result {
            // `queryRunningElapsed` is refreshed on every animation frame (`CA:714-741`), and only
            // `QueryLoadingState` reads it: frames are asked for only while that view is drawn.
            window.request_animation_frame();
        }

        // Vue mounts the `DataGrid` for the active result whenever the run has a table
        // (`hasTabularResult`, `CA:1882`); a set without columns shows `grid.querySuccess` and the
        // footer with its affected rows.
        let grid = match (&snap.active, snap.view) {
            (Some(active), OutputView::Result)
                if (active.set.has_columns() || snap.has_tabular_result) && !active.set.is_error =>
            {
                Some(self.grid_for(active, window, cx))
            }
            _ => None,
        };

        let mut root = v_flex()
            .id("result-pane")
            .debug_selector(|| "result-pane".into())
            .size_full()
            .min_h_0()
            .relative()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_sm();
        if let Some(grid) = &grid {
            // A tabular result in the Result view has the switcher and the result actions in the
            // grid's toolbar (`CA:1944-1995`); the other cases keep the standalone row (`CA:1928`).
            let (leading, actions) = self.toolbar_slots(&snap, cx);
            let loading = snap.paging || snap.loading;
            let footer = snap.active.as_ref().map(|active| self.footer_props(&snap, active));
            let export = snap.active.as_ref().and_then(|active| self.export_setup(active, cx));
            grid.update(cx, |grid, cx| {
                grid.set_export_setup(export);
                grid.set_toolbar_slots(Some(leading), Some(actions), cx);
                grid.set_loading(loading, cx);
                if let Some(footer) = footer {
                    grid.set_footer_props(footer, cx);
                }
            });
        }
        if snap.has_output {
            let header = self.render_header(&snap, &theme, window, cx);
            root = root.child(header);
            if grid.is_none() {
                root = root.child(self.render_view_row(&snap, &theme, window, cx));
            }
        }
        if snap.monitoring {
            root = root.child(self.render_monitor_banner(&snap, &theme, cx));
        }
        root.child(self.render_body(&snap, grid, &theme, window, cx)).child(self.run_menu.clone()).into_any_element()
    }
}

/// `bg-muted/20`.
pub(crate) fn muted_20(theme: &DbxTheme) -> Rgba {
    with_opacity(theme.muted, 0.2)
}

/// An icon-only header button `h-6 w-7` (`variant="ghost" size="icon"`).
pub(crate) fn header_icon_button_custom_hover(
    id: &'static str,
    enabled: bool,
    theme: &DbxTheme,
) -> Stateful<gpui_kit::Div> {
    views::vue_button_custom_hover(id, Variant::Ghost, enabled, theme)
        .w(ds(ICON_BUTTON_W))
        .h(ds(ICON_BUTTON_H))
        .flex_shrink_0()
}

/// Used by the views to lay out a centred column.
pub(crate) fn centered() -> gpui_kit::Div {
    h_flex().size_full().items_center().justify_center()
}

#[cfg(test)]
mod tests;
