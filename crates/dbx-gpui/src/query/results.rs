//! The result model of one query tab: what Vue keeps in `tab.result` / `tab.results` /
//! `tab.resultRuns` and decides in `executeTabSql` (`stores/queryStore.ts`, "QS" below).
//!
//! The rule this module exists for (owner feedback FB1): running a query again replaces the
//! displayed result. A result is kept as a *run* only when the tab's auto-keep (the pin in the
//! result toolbar) is on, when the run was started with "run in new result", or when the active
//! run is pinned (`QS:5633-5654`). Everything else is the exact bookkeeping around those
//! decisions: capture, in-place refresh, restore after cancel, close and clear.
//!
//! Storage differs from Vue on purpose. Vue copies the active run into the tab fields and keeps
//! both in sync (`projectResultRun`, `syncActiveResultRunFromDisplayed`); here a result lives in
//! exactly one place, the active run or [`QueryResults::current`], so rows are never cloned and
//! closing a result frees it.
//!
//! The result runtime cache (P2.7 Task 7, P2.4 Ruling R3) is driven by the query surface over the hooks
//! at the end of [`QueryResults`]: a run that is not active is written to `tab_runtime_cache` and its
//! rows are dropped (`evictInactiveResultRunPayloads`, `QS:1873-1890`); a tab that is not in front can
//! lose its displayed result the same way (`evictCachedResult`, `QS:2148-2163`); both come back from the
//! cache when shown again. [`ResultRun::loaded`] and [`CacheMeta`] are `resultRunHasPayload` and
//! `resultCacheKey` / `resultCacheState` / `resultEvicted`. The model itself does no I/O: it records the
//! cache rows that became stale ([`QueryResults::take_pending_deletes`]) for the surface to delete.
//!
//! Rows are kept compact (owner feedback FB8). dbx-core returns `Vec<Vec<serde_json::Value>>`,
//! about `size_of::<Value>()` (72 or 80) bytes per cell plus a heap block per string and number;
//! the executor re-encodes it once, on the runtime's blocking pool and not on the UI thread,
//! consuming the original so its rows are freed as they are encoded, into [`CompactResult`] (a tag
//! and the text per cell); [`ResultSet::from_shared`] takes that result as it is
//! ([`ResultSet::new`] converts a `QueryResult` for tests and the error pane). Everything
//! downstream, the summary, the grid and the pane, shares that one `Arc`. When the last `Arc` of a
//! big result goes (re-run, close, clear) its rows free their buffers and ask the OS to take the
//! pages back, from a worker thread (`CompactRows::drop`, `memory`).
//!
//! The model holds no GPUI types. The result pane owns the grid entities, keyed by
//! `(run id or current, result index)`.

use std::sync::{Arc, Weak};

use dbx_app::events::QueryBatchProgress;
use dbx_core::backend_error::BackendError;
use dbx_core::types::QueryResult;

use super::executor::QueryTarget;
use super::rules::middle_ellipsis;
use crate::grid::{CellRef, CompactResult};
use crate::i18n::backend_errors::translate_structured_backend_error;
use crate::i18n::Translate;
use crate::tabs::persist::{PersistedResults, SavedResultRun};
pub use crate::tabs::result_cache::ResultCacheState;

/// Milliseconds since the epoch (`Date.now()`).
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
}

/// Where a result set stands in the statement that produced it, when that statement was rewritten
/// with `LIMIT`/`OFFSET` so the set holds one page (a single `SELECT`, or a statement of a batch
/// under `BATCH_PAGINATION_OWNER_OVERRIDE`). The pager re-runs `statement` for another page.
/// Holds the statement text and the target ids only, no secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetPage {
    /// The statement as the user wrote it (not the paged SQL): the pager asks the planner for the
    /// page, as Tauri's `paginate` does.
    pub statement: String,
    /// Where the statement ran; a page is fetched from there, whatever the tab points at now.
    pub target: QueryTarget,
    /// Rows skipped before this page.
    pub offset: usize,
    /// The page size this page was fetched with (`DataGrid.vue` `pageSize`).
    pub limit: usize,
    /// The exact row count of the statement when this page proved it (a short page).
    pub total: Option<usize>,
}

/// One displayed result: the rows plus what the result pane and summary need about the statement
/// that produced them (`annotateQueryResultSources`, `statement_index`, `execution_error`).
#[derive(Debug, Clone)]
pub struct ResultSet {
    pub result: Arc<CompactResult>,
    /// `Some` when this set is one page of its statement and the pager can fetch the others.
    pub page: Option<SetPage>,
    /// `execution_error`: this set is an error pane (one `Error` column), not data.
    pub is_error: bool,
    pub error: Option<BackendError>,
    pub source_statement: Option<String>,
    pub source_label: Option<String>,
    pub source_from: Option<usize>,
    pub source_to: Option<usize>,
    pub statement_index: Option<usize>,
    /// SQL Server TDS informational message pseudo-result (`server_message`).
    pub server_message: bool,
}

impl ResultSet {
    /// Takes dbx-core's result and compacts its rows (see the module docs); `result` is consumed,
    /// so its `Value` rows do not outlive this call.
    pub fn new(result: QueryResult) -> Self {
        Self::from_compact(CompactResult::from(result))
    }

    pub fn from_compact(result: CompactResult) -> Self {
        Self::from_shared(Arc::new(result))
    }

    /// A result the executor already compacted on the runtime (FB8): no conversion, no copy.
    pub fn from_shared(result: Arc<CompactResult>) -> Self {
        Self {
            result,
            page: None,
            is_error: false,
            error: None,
            source_statement: None,
            source_label: None,
            source_from: None,
            source_to: None,
            statement_index: None,
            server_message: false,
        }
    }

    /// `toErrorResult` (`QS:4625-4638`): one `Error` column, the translated message in row 0.
    /// `message` comes from `translate_any_backend_error`.
    pub fn error_result(message: &str, error: Option<BackendError>) -> Self {
        let result: QueryResult = serde_json::from_value(serde_json::json!({
            "columns": ["Error"],
            "rows": [[message]],
            "affected_rows": 0,
            "execution_time_ms": 0,
        }))
        .expect("error result shape");
        let mut set = Self::new(result);
        set.is_error = true;
        set.error = error;
        set
    }

    pub fn has_columns(&self) -> bool {
        !self.result.columns.is_empty()
    }

    /// The message of an error set: `String(result.rows[0]?.[0] ?? "")`.
    pub fn error_text(&self) -> String {
        self.result.rows.cell(0, 0).map(cell_text).unwrap_or_default()
    }
}

/// JS `String(value ?? "")` for a result cell.
fn cell_text(cell: CellRef<'_>) -> String {
    match cell {
        CellRef::Null => String::new(),
        CellRef::Bool(flag) => flag.to_string(),
        CellRef::Str(text) | CellRef::Number(text) | CellRef::Json(text) => text.to_owned(),
    }
}

/// `BatchSqlExecution` item status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchStatus {
    Pending,
    Running,
    Success,
    Error,
    Skipped,
    Cancelled,
}

impl BatchStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            BatchStatus::Pending => "pending",
            BatchStatus::Running => "running",
            BatchStatus::Success => "success",
            BatchStatus::Error => "error",
            BatchStatus::Skipped => "skipped",
            BatchStatus::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BatchItem {
    pub statement_index: usize,
    pub sql: String,
    pub from: usize,
    pub to: usize,
    pub status: BatchStatus,
    /// Translated message (`item.error`).
    pub error: Option<String>,
    /// `item.errorDetails?.code`, which `finishBatchSqlExecution` compares with `DBX-JDBC-2003`.
    pub error_code: Option<String>,
    /// `item.errorDetails?.diagnostics?.category` (`"sql"` marks a recoverable statement error).
    pub error_category: Option<String>,
    /// Absent until the statement reports; the summary then falls back to the result's value.
    pub affected_rows: Option<u64>,
    pub execution_time_ms: Option<u128>,
}

impl BatchItem {
    pub fn new(statement_index: usize, sql: &str, from: usize, to: usize, status: BatchStatus) -> Self {
        Self {
            statement_index,
            sql: sql.to_string(),
            from,
            to,
            status,
            error: None,
            error_code: None,
            error_category: None,
            affected_rows: None,
            execution_time_ms: None,
        }
    }
}

/// `error.diagnostics?.category`. dbx-core keeps the field private but serialises it, so it is
/// read from the envelope's JSON (no backend change).
pub fn backend_error_category(error: &BackendError) -> Option<String> {
    let diagnostics = serde_json::to_value(error.diagnostics()?).ok()?;
    diagnostics.get("category")?.as_str().map(str::to_owned)
}

/// `BatchSqlExecution` (`createBatchSqlExecution`, `QS:357`). The caller builds it from the
/// statement ranges: the first item `Running`, the rest `Pending`.
#[derive(Debug, Clone, PartialEq)]
pub struct BatchExecution {
    pub execution_id: String,
    pub total: usize,
    pub completed: usize,
    pub items: Vec<BatchItem>,
    /// `continueOnErrorOnBatch`: after a failed statement the next one still runs.
    pub continue_on_error: bool,
}

impl BatchExecution {
    fn count_completed(&mut self) {
        self.completed =
            self.items.iter().filter(|item| matches!(item.status, BatchStatus::Success | BatchStatus::Error)).count();
    }
}

/// What is on screen for a tab, or kept by a run.
#[derive(Debug, Clone)]
pub struct Displayed {
    /// One set for a plain result; several for a multi-statement execution (`tab.results`).
    pub sets: Vec<ResultSet>,
    pub active: usize,
    /// `resultBaseSql`.
    pub base_sql: String,
    pub page_limit: Option<usize>,
    pub page_offset: Option<usize>,
    pub count_sql: Option<String>,
    pub total_rows: Option<usize>,
    /// `resultTotalRowCountLoading`: the automatic count (`autoCalculateTotalRows`) is running.
    pub total_loading: bool,
    /// `resultGridRevision`: new for every result a run publishes, kept by a page swap. The grid
    /// drops its own count when it changes (Vue re-keys the `DataGrid`, `QS:4711`).
    pub revision: u64,
    pub batch: Option<BatchExecution>,
}

/// The next `resultGridRevision`.
fn next_revision() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl Displayed {
    /// The shape `executeTabSql` publishes (`QS:6660-6690`): one result stays plain; several pick
    /// the first error, else the first result with columns, else the first.
    pub fn from_sets(sets: Vec<ResultSet>, base_sql: &str) -> Self {
        let active = if sets.len() > 1 {
            sets.iter()
                .position(|set| set.is_error)
                .or_else(|| sets.iter().position(ResultSet::has_columns))
                .unwrap_or(0)
        } else {
            0
        };
        Self {
            sets,
            active,
            base_sql: base_sql.to_string(),
            page_limit: None,
            page_offset: None,
            count_sql: None,
            total_rows: None,
            total_loading: false,
            revision: next_revision(),
            batch: None,
        }
    }

    /// `tab.result`.
    pub fn active_set(&self) -> Option<&ResultSet> {
        self.sets.get(self.active)
    }

    /// `tab.activeResultIndex`: set only for a multi-result group.
    pub fn active_result_index(&self) -> Option<usize> {
        (self.sets.len() > 1).then_some(self.active)
    }

    /// Which payload this is: the grid revision and the rows of every set. A write to the result cache is
    /// applied only while the payload it wrote is still the one shown (`tab.result === result`, `QS:2151`).
    pub fn identity(&self) -> PayloadIdentity {
        PayloadIdentity {
            revision: self.revision,
            results: self.sets.iter().map(|set| Arc::as_ptr(&set.result) as usize).collect(),
        }
    }

    /// The rows of every set (shared).
    pub fn results(&self) -> Vec<Arc<CompactResult>> {
        self.sets.iter().map(|set| set.result.clone()).collect()
    }
}

/// See [`Displayed::identity`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PayloadIdentity {
    revision: u64,
    results: Vec<usize>,
}

/// `resultCacheKey`, `resultCacheState` and `resultEvicted` of a tab or a run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CacheMeta {
    /// The `tab_runtime_cache` row that holds (or will hold) the payload.
    pub key: Option<String>,
    pub state: Option<ResultCacheState>,
    /// The payload was moved to the cache and is not in memory.
    pub evicted: bool,
}

/// A kept result (`tab.resultRuns[]`).
#[derive(Debug, Clone)]
pub struct ResultRun {
    pub id: u64,
    /// `run.id` as persisted (a uuid): the cache key and the open-tabs payload name the run by it.
    pub uid: String,
    pub title: String,
    pub sequence: u32,
    pub sql: String,
    /// `run.createdAt` (ms).
    pub created_at: i64,
    pub pinned: bool,
    /// The run's result. Without a payload ([`Self::loaded`] false) it holds no set, only the base SQL.
    pub displayed: Displayed,
    /// `resultRunHasPayload`: false after an eviction and for a restored run until its snapshot is read.
    pub loaded: bool,
    pub cache: CacheMeta,
    /// `activeResultIndex` of a run whose payload is not in memory.
    pub saved_active_index: Option<usize>,
}

impl ResultRun {
    /// `run.activeResultIndex`.
    pub fn active_result_index(&self) -> Option<usize> {
        if self.loaded {
            self.displayed.active_result_index()
        } else {
            self.saved_active_index
        }
    }

    /// Drops the payload and keeps the metadata; the old payload is returned so the caller decides where
    /// it is freed.
    fn take_payload(&mut self) -> Displayed {
        self.saved_active_index = self.active_result_index();
        self.loaded = false;
        let empty = Displayed::from_sets(Vec::new(), &self.displayed.base_sql);
        std::mem::replace(&mut self.displayed, empty)
    }

    /// Puts a payload back (from the cache or a new result).
    fn put_payload(&mut self, displayed: Displayed) {
        self.displayed = displayed;
        self.loaded = true;
        self.cache.evicted = false;
        self.cache.state = Some(ResultCacheState::Memory);
    }
}

/// How the run strip renders (`resultRunDisplayMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RunDisplayMode {
    #[default]
    Tabs,
    List,
}

impl RunDisplayMode {
    pub fn from_setting(value: &str) -> Self {
        if value == "list" {
            RunDisplayMode::List
        } else {
            RunDisplayMode::Tabs
        }
    }
}

/// The output views a query result can show. Profile arrives with a later plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputView {
    Result,
    Summary,
    Chart,
    Messages,
    /// The explain plan (`activeOutputView === "explain"`, P4.1).
    Explain,
}

/// `defaultViewForResult` (`lib/query/queryResultDefaultView.ts`): a message-only result opens the
/// messages view; routine DML keeps the summary.
pub fn default_view_for_result(result: &CompactResult) -> OutputView {
    let message_only =
        result.columns.is_empty() && result.rows.is_empty() && result.affected_rows == 0 && !result.messages.is_empty();
    if message_only {
        OutputView::Messages
    } else {
        OutputView::Summary
    }
}

/// `tabularResultItems` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabularItem {
    /// Index into the sets.
    pub index: usize,
    /// 1-based position among the sets that have columns.
    pub n: usize,
    pub label: Option<String>,
    pub display_label: Option<String>,
    pub label_truncated: bool,
    pub title: Option<String>,
}

/// `tabularResultItems(results)`.
pub fn tabular_items_of(sets: &[ResultSet]) -> Vec<TabularItem> {
    sets.iter()
        .enumerate()
        .filter(|(_, set)| set.has_columns())
        .enumerate()
        .map(|(ordinal, (index, set))| {
            let label = set.source_label.clone();
            let display_label = label.as_deref().map(|text| middle_ellipsis(text, 24));
            let label_truncated = label.is_some() && display_label != label;
            // `sourceLabel || sourceStatement`: an empty label falls through.
            let title =
                set.source_label.clone().filter(|text| !text.is_empty()).or_else(|| set.source_statement.clone());
            TabularItem { index, n: ordinal + 1, label, display_label, label_truncated, title }
        })
        .collect()
}

/// `ExecutionSummaryItem`.
#[derive(Debug, Clone)]
pub struct SummaryItem {
    pub result: Option<Arc<CompactResult>>,
    pub index: usize,
    pub statement_index: usize,
    pub sql: Option<String>,
    pub source_from: Option<usize>,
    pub source_to: Option<usize>,
    pub status: BatchStatus,
    pub error: Option<String>,
    pub returned_columns: usize,
    pub returned_rows: usize,
    pub affected_rows: u64,
    pub row_count: u64,
    pub execution_time_ms: u128,
    pub has_tabular_result: bool,
    pub is_error: bool,
}

/// `executionSummaryItems(tab)`.
pub fn summary_items_of(sets: &[ResultSet], batch: Option<&BatchExecution>) -> Vec<SummaryItem> {
    if let Some(batch) = batch.filter(|batch| !batch.items.is_empty()) {
        // The map keeps the last result written for an index (later sets overwrite earlier ones).
        // Built once, so a long script is O(items + sets), not O(items × sets).
        let map: std::collections::HashMap<usize, &ResultSet> =
            sets.iter().enumerate().map(|(position, set)| (set.statement_index.unwrap_or(position), set)).collect();
        let by_statement = |statement_index: usize| -> Option<&ResultSet> { map.get(&statement_index).copied() };
        return batch
            .items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let set = by_statement(item.statement_index);
                let returned_rows = set.map_or(0, |set| set.result.rows.len());
                let affected_rows = item.affected_rows.or_else(|| set.map(|set| set.result.affected_rows)).unwrap_or(0);
                let has_tabular_result = set.is_some_and(ResultSet::has_columns);
                SummaryItem {
                    result: set.map(|set| set.result.clone()),
                    index,
                    statement_index: item.statement_index,
                    sql: Some(item.sql.clone()),
                    source_from: Some(item.from),
                    source_to: Some(item.to),
                    status: item.status,
                    error: item.error.clone(),
                    returned_columns: set.map_or(0, |set| set.result.columns.len()),
                    returned_rows,
                    affected_rows,
                    row_count: if has_tabular_result { returned_rows as u64 } else { affected_rows },
                    execution_time_ms: item
                        .execution_time_ms
                        .or_else(|| set.map(|set| set.result.execution_time_ms))
                        .unwrap_or(0),
                    has_tabular_result,
                    is_error: item.status == BatchStatus::Error,
                }
            })
            .collect();
    }
    sets.iter()
        .enumerate()
        .map(|(index, set)| {
            let has_tabular_result = set.has_columns();
            SummaryItem {
                result: Some(set.result.clone()),
                index,
                statement_index: set.statement_index.unwrap_or(index),
                sql: set.source_statement.clone(),
                source_from: set.source_from,
                source_to: set.source_to,
                status: if set.is_error { BatchStatus::Error } else { BatchStatus::Success },
                error: set.is_error.then(|| set.error_text()),
                returned_columns: set.result.columns.len(),
                returned_rows: set.result.rows.len(),
                affected_rows: set.result.affected_rows,
                row_count: if has_tabular_result { set.result.rows.len() as u64 } else { set.result.affected_rows },
                execution_time_ms: set.result.execution_time_ms,
                has_tabular_result,
                is_error: set.is_error,
            }
        })
        .collect()
}

/// How an execution ended.
#[derive(Debug, Clone)]
pub enum Outcome {
    Results(Vec<ResultSet>),
    /// The command failed after dispatch; the set is `toErrorResult(e)`.
    Error(ResultSet),
    /// The command failed before anything was sent (`!executionDispatched`): a retained result is
    /// restored instead of showing the error (`QS:6834-6838`).
    Undispatched(ResultSet),
}

/// The backend's answer to a cancel request (`cancelTabExecution`, `QS:7293-7360`).
#[derive(Debug, Clone)]
pub enum CancelOutcome {
    /// `cancel_query` returned true. The execution keeps running until its own answer arrives (or
    /// [`QueryResults::settle_cancel`] gives up waiting).
    Acknowledged,
    /// `cancel_query` returned false: nothing was running, so the execution is over.
    Declined,
    /// `cancel_query` failed; the set is `toErrorResult(e)`.
    Failed(ResultSet),
}

/// Proof that an execution was started by [`QueryResults::begin`]. Only `begin` builds one, so a
/// late result can only be matched against the execution it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionTicket {
    pub execution_id: String,
    capture_new_run: bool,
    reuse_run: Option<u64>,
}

impl ExecutionTicket {
    /// The execution will append a new run when it finishes.
    pub fn captures_new_run(&self) -> bool {
        self.capture_new_run
    }

    /// The pinned active run was swapped for this unpinned run, which the execution refreshes.
    pub fn reuses_run(&self) -> Option<u64> {
        self.reuse_run
    }
}

struct Execution {
    id: String,
    /// `captureResultRun`.
    capture: bool,
    /// `pendingResultRunRestores`: the run to bring back if the execution is cancelled.
    restore_run: Option<u64>,
    /// `executingResultRunId`: the run being refreshed in place.
    executing_run: Option<u64>,
    cancelling: bool,
    /// The grid's Refresh (`onReloadData` with `preserveResultDuringExecution` and
    /// `preserveActiveResultIndex`, `useDataGridActions.ts:317-364`).
    refresh: bool,
    /// A live stream (Redis MONITOR) published into this execution: it already owns its run, so the final
    /// answer replaces it in place and never captures another one.
    streamed: bool,
}

/// The result state of one query tab.
pub struct QueryResults {
    auto_keep: bool,
    /// `tab.result*` when no run is active.
    current: Option<Displayed>,
    runs: Vec<ResultRun>,
    active_run: Option<u64>,
    next_run_id: u64,
    result_base_sql: Option<String>,
    last_executed_sql: Option<String>,
    /// `tab.batchSqlExecution`.
    batch: Option<BatchExecution>,
    exec: Option<Execution>,
    /// `options.resultBaseSql` for the execution in flight.
    pending_base_sql: Option<String>,
    /// `tab.resultCacheKey` / `resultCacheState` / `resultEvicted`: the displayed result moved to the cache.
    tab_cache: CacheMeta,
    /// `tab.resultAccessedAt` (ms).
    accessed_at: i64,
    /// `tab.resultAutoSave` is a boolean (toggled, restored, or seeded by `defaultAutoKeepResults`); only
    /// then is it persisted (`OTP:214`).
    auto_keep_set: bool,
    /// Cache rows that no longer hold anything shown (`deleteTabResultSnapshot`), for the surface.
    pending_deletes: Vec<String>,
    /// The active run became active without its payload: the surface reads it from the cache.
    active_load_requested: bool,
    /// `batchResume` of the execution in flight (P2.8 Task 8): the results kept from before the
    /// resumed statement and that statement's index.
    resume: Option<(Vec<ResultSet>, usize)>,
}

/// `offsetBatchQueryResultIndexes` + `mergeBatchQueryResults` (`batchSqlRecovery.ts`): the
/// resumed sets are numbered from `start`, and the previous sets before the first resumed one stay.
pub fn merge_resumed_sets(previous: Vec<ResultSet>, mut resumed: Vec<ResultSet>, start: usize) -> Vec<ResultSet> {
    if start > 0 {
        for (fallback, set) in resumed.iter_mut().enumerate() {
            set.statement_index = Some(start + set.statement_index.unwrap_or(fallback));
        }
    }
    if resumed.is_empty() {
        return previous;
    }
    let first = resumed.iter().enumerate().map(|(i, set)| set.statement_index.unwrap_or(i)).min().unwrap_or(start);
    let mut merged: Vec<ResultSet> = previous
        .into_iter()
        .enumerate()
        .filter(|(i, set)| set.statement_index.unwrap_or(*i) < first)
        .map(|(_, set)| set)
        .collect();
    merged.extend(resumed);
    merged
}

impl QueryResults {
    /// `executeTabSql(..., { batchResume })` (`queryStore.resumeBatchSql`): the displayed result stays
    /// while the remaining statements run (`preserveResultDuringExecution`), `batch` is the prepared
    /// batch (`prepareBatchSqlRecovery`) and the answer is merged with `previous`.
    pub fn begin_resume(
        &mut self,
        sql: &str,
        batch: BatchExecution,
        previous: Vec<ResultSet>,
        start: usize,
    ) -> ExecutionTicket {
        let ticket = self.begin_with(sql, false, Some(batch), true);
        self.resume = Some((previous, start));
        ticket
    }

    /// `prepareBatchSqlRecovery(batch, executionId, start)`: the statements from `start` run again.
    pub fn prepare_batch_recovery(batch: &BatchExecution, start: usize) -> BatchExecution {
        let mut resumed = batch.clone();
        for (index, item) in resumed.items.iter_mut().enumerate().skip(start) {
            item.status = if index == start { BatchStatus::Running } else { BatchStatus::Pending };
            item.execution_time_ms = None;
            item.affected_rows = None;
            item.error = None;
            item.error_code = None;
            item.error_category = None;
        }
        resumed.count_completed();
        resumed
    }

    /// The sets of the displayed result (`tab.results`), for a resume.
    pub fn displayed_sets(&self) -> Vec<ResultSet> {
        self.displayed().map(|displayed| displayed.sets.clone()).unwrap_or_default()
    }
    /// `auto_keep_default` is `defaultAutoKeepResults` (`settingsStore.ts:1060`, applied at `QS:1035`).
    pub fn new(auto_keep_default: bool) -> Self {
        Self {
            auto_keep: auto_keep_default,
            current: None,
            runs: Vec::new(),
            active_run: None,
            next_run_id: 1,
            result_base_sql: None,
            last_executed_sql: None,
            batch: None,
            exec: None,
            pending_base_sql: None,
            tab_cache: CacheMeta::default(),
            accessed_at: 0,
            auto_keep_set: auto_keep_default,
            pending_deletes: Vec::new(),
            active_load_requested: false,
            resume: None,
        }
    }

    // ---- reads ----

    /// What is shown: the current result, or the active run's while its payload is in memory.
    pub fn displayed(&self) -> Option<&Displayed> {
        match self.active_run {
            Some(id) => self.runs.iter().find(|run| run.id == id && run.loaded).map(|run| &run.displayed),
            None => self.current.as_ref(),
        }
    }

    pub fn displayed_mut(&mut self) -> Option<&mut Displayed> {
        match self.active_run {
            Some(id) => self.runs.iter_mut().find(|run| run.id == id && run.loaded).map(|run| &mut run.displayed),
            None => self.current.as_mut(),
        }
    }

    pub fn runs(&self) -> &[ResultRun] {
        &self.runs
    }

    pub fn active_run(&self) -> Option<u64> {
        self.active_run
    }

    pub fn auto_keep(&self) -> bool {
        self.auto_keep
    }

    pub fn is_executing(&self) -> bool {
        self.exec.is_some()
    }

    pub fn is_cancelling(&self) -> bool {
        self.exec.as_ref().is_some_and(|exec| exec.cancelling)
    }

    /// `tab.executionId`.
    pub fn execution_id(&self) -> Option<&str> {
        self.exec.as_ref().map(|exec| exec.id.as_str())
    }

    /// `tab.executingResultRunId`: the run an execution refreshes in place (`None` while an
    /// execution will create a new run, or when nothing runs).
    pub fn executing_run(&self) -> Option<u64> {
        self.exec.as_ref().and_then(|exec| exec.executing_run)
    }

    /// `tab.resultBaseSql`.
    pub fn base_sql(&self) -> Option<&str> {
        self.result_base_sql.as_deref()
    }

    /// `tab.lastExecutedSql`.
    pub fn last_executed_sql(&self) -> Option<&str> {
        self.last_executed_sql.as_deref()
    }

    /// `tab.lastExecutedSql` read back from the open-tabs payload (P2.7 Task 6): nothing has run in this
    /// session yet, so it only seeds the base text of a refresh.
    pub fn restore_last_executed_sql(&mut self, sql: String) {
        self.last_executed_sql = Some(sql);
    }

    /// `tab.batchSqlExecution`.
    pub fn batch(&self) -> Option<&BatchExecution> {
        self.batch.as_ref()
    }

    /// Test hook: a server reports a native SQL failure as `DBX-JDBC-4001` / category `sql`, but the
    /// SQLite path reports a legacy backend error, so the recovery tests stand the category in.
    #[cfg(test)]
    pub(crate) fn mark_batch_item_sql_error(&mut self, index: usize) {
        if let Some(item) = self.batch.as_mut().and_then(|batch| batch.items.get_mut(index)) {
            item.error_code = Some("DBX-JDBC-4001".to_owned());
            item.error_category = Some("sql".to_owned());
        }
    }

    /// `visibleResultItems`: the chips of the result navigator.
    pub fn tabular_items(&self) -> Vec<TabularItem> {
        self.displayed().map(|displayed| tabular_items_of(&displayed.sets)).unwrap_or_default()
    }

    /// `executionSummaryItems(tab)`.
    pub fn summary_items(&self) -> Vec<SummaryItem> {
        summary_items_of(self.displayed().map_or(&[][..], |displayed| displayed.sets.as_slice()), self.batch.as_ref())
    }

    /// `hasQueryOutput` without the Explain parts (`lib/query/queryOutput.ts`): an evicted result
    /// counts. `ResultModel::has_query_output` adds the explain half (`QO:6`).
    pub fn has_query_output(&self) -> bool {
        self.displayed().is_some() || !self.runs.is_empty() || self.is_executing() || self.tab_cache.evicted
    }

    // ---- auto-keep ----

    /// `toggleResultAutoSave` (`QS:1992-2004`). Turning it on captures the displayed result as a run.
    pub fn toggle_auto_keep(&mut self) -> bool {
        self.auto_keep_set = true;
        self.auto_keep = !self.auto_keep;
        if self.auto_keep && !self.is_executing() && self.active_run.is_none() {
            if let Some(displayed) = self.current.take() {
                let sql = self.display_sql();
                self.capture(displayed, sql);
            }
        }
        self.auto_keep
    }

    /// `resultBaseSql ?? lastExecutedSql ?? sql`: the SQL a run captured from the display is titled with.
    fn display_sql(&self) -> String {
        self.result_base_sql.clone().or_else(|| self.last_executed_sql.clone()).unwrap_or_default()
    }

    // ---- executing ----

    /// `executeTabSql` up to the dispatch (`QS:5633-5725`). `sql` is the statement text sent.
    pub fn begin(&mut self, sql: &str, open_in_new_result: bool, batch: Option<BatchExecution>) -> ExecutionTicket {
        self.begin_with(sql, open_in_new_result, batch, false)
    }

    /// [`begin`](Self::begin) for the grid's Refresh (`onReloadData`, `useDataGridActions.ts:317-364`):
    /// `preserveResultDuringExecution` keeps the displayed result (and so its grid) on screen until
    /// the answer lands, and [`finish`](Self::finish) keeps the active set of a group
    /// (`preserveActiveResultIndex`) and the grid revision (only `executeCurrentSql` re-keys the
    /// grid, `QS:4711`).
    pub fn begin_refresh(&mut self, sql: &str, batch: Option<BatchExecution>) -> ExecutionTicket {
        self.begin_with(sql, false, batch, true)
    }

    fn begin_with(
        &mut self,
        sql: &str,
        open_in_new_result: bool,
        batch: Option<BatchExecution>,
        refresh: bool,
    ) -> ExecutionTicket {
        self.resume = None;
        // Auto-keep needs two independent decisions: keep the displayed run visible while the
        // request is pending, then capture the answer as another run (`captureAutoSavedResultRun`).
        let capture_auto = self.auto_keep && (self.active_run.is_some() || self.current.is_some());
        let mut capture = open_in_new_result || capture_auto;
        let mut reuse_run = None;
        if !capture && !self.auto_keep && self.active_run.is_some() {
            // A pinned run is never replaced: refresh the first unpinned run, else append one.
            let active_pinned =
                self.active_run.and_then(|id| self.runs.iter().find(|run| run.id == id)).is_some_and(|run| run.pinned);
            if active_pinned {
                if let Some(reusable) = self.runs.iter().find(|run| !run.pinned).map(|run| run.id) {
                    self.project(reusable);
                    reuse_run = Some(reusable);
                } else {
                    capture = true;
                }
            }
        }
        // `QS:5695`: `options.preserveResultDuringExecution === true || captureAutoSavedResultRun || ...`.
        let preserve = refresh || capture_auto || (self.active_run.is_some() && !self.auto_keep && !capture);
        let update_active = self.active_run.is_some() && preserve;
        let previous_sql = self.display_sql();
        self.last_executed_sql = Some(sql.to_string());

        let had_active = self.active_run.is_some();
        let mut captured_now = false;
        if capture && !had_active {
            if let Some(displayed) = self.current.take() {
                self.capture(displayed, previous_sql);
                captured_now = true;
            }
        }
        let restore_run = if capture { self.active_run } else { None };
        let executing_run = if !capture && update_active { self.active_run } else { None };
        let id = uuid::Uuid::new_v4().to_string();
        self.batch = batch.map(|mut batch| {
            batch.execution_id = id.clone();
            batch
        });
        // Vue clears the active run id here and keeps `tab.result` on screen when it is preserved.
        // The result lives only in the run, so the run stays active in that one case.
        if !update_active && !(captured_now && preserve) {
            self.active_run = None;
        }
        if !preserve {
            self.current = None;
        }
        self.pending_base_sql = None;
        self.exec = Some(Execution {
            id: id.clone(),
            capture,
            restore_run,
            executing_run,
            cancelling: false,
            refresh,
            streamed: false,
        });
        ExecutionTicket { execution_id: id, capture_new_run: capture, reuse_run }
    }

    /// The pager's answer: swaps the rows of set `index` of the displayed result for `result`, the
    /// page `page` describes. The old rows are freed here (the last `Arc` of a big result frees its
    /// buffers, see `CompactRows::drop`). `expected` is a `Weak` of the `Arc` the page was asked
    /// for; if the set was replaced meanwhile (a new run, another run shown, the result closed), or
    /// an execution is running, nothing changes and `false` is returned.
    pub fn replace_page(
        &mut self,
        index: usize,
        expected: &Weak<CompactResult>,
        result: Arc<CompactResult>,
        page: SetPage,
    ) -> bool {
        self.replace_page_with(index, expected, result, page, false)
    }

    /// [`replace_page`](Self::replace_page); with `keep_total` a page that did not prove its total
    /// keeps the one shown, because the automatic count starts over it (a page passes
    /// `preserveTotalRowCountDuringExecution`, `useDataGridActions.ts:405-407`, and only a skipped
    /// count clears it, `QS:5500-5503`).
    pub fn replace_page_with(
        &mut self,
        index: usize,
        expected: &Weak<CompactResult>,
        result: Arc<CompactResult>,
        page: SetPage,
        keep_total: bool,
    ) -> bool {
        if self.is_executing() {
            return false;
        }
        let Some(displayed) = self.displayed_mut() else { return false };
        let single = displayed.sets.len() == 1;
        let Some(set) = displayed.sets.get_mut(index) else { return false };
        if !std::ptr::eq(Arc::as_ptr(&set.result), Weak::as_ptr(expected)) {
            return false;
        }
        if single {
            displayed.page_offset = Some(page.offset);
            displayed.page_limit = Some(page.limit);
            if page.total.is_some() || !keep_total {
                displayed.total_rows = page.total;
            }
            displayed.total_loading = false;
        }
        let set = &mut displayed.sets[index];
        set.result = result;
        set.page = Some(page);
        true
    }

    /// `resultTotalRowCountLoading = true` for the displayed single result whose rows are
    /// `expected` (the automatic count starts). False when that result is gone.
    pub fn begin_auto_total(&mut self, expected: &Weak<CompactResult>) -> bool {
        match self.single_displayed_mut(expected) {
            Some(displayed) => {
                displayed.total_loading = true;
                true
            }
            None => false,
        }
    }

    /// `setQueryTotalRowCountIfCurrent` (`QS:5456-5463`): the automatic count's answer lands only
    /// on the result it counted (a newer run or page drops it). False when it was dropped.
    pub fn finish_auto_total(&mut self, expected: &Weak<CompactResult>, total: Option<usize>) -> bool {
        match self.single_displayed_mut(expected) {
            Some(displayed) => {
                displayed.total_rows = total;
                displayed.total_loading = false;
                true
            }
            None => false,
        }
    }

    fn single_displayed_mut(&mut self, expected: &Weak<CompactResult>) -> Option<&mut Displayed> {
        let displayed = self.displayed_mut()?;
        let same =
            displayed.sets.len() == 1 && std::ptr::eq(Arc::as_ptr(&displayed.sets[0].result), Weak::as_ptr(expected));
        same.then_some(displayed)
    }

    /// `options.resultBaseSql`: the base SQL to publish when it differs from the SQL sent
    /// (pagination, sorting). Without it the SQL passed to [`begin`](Self::begin) is the base.
    pub fn set_result_base_sql(&mut self, ticket: &ExecutionTicket, base_sql: String) {
        if self.matches(&ticket.execution_id) {
            self.pending_base_sql = Some(base_sql);
        }
    }

    /// A live stream's snapshot (Redis MONITOR, `QS:5832-5851`): replaces the displayed result of the running
    /// execution in place, annotated with the source `MONITOR`, and keeps the execution open (`is_executing`
    /// stays true; no history row, no [`finish`](Self::finish)). The first call places the result like a
    /// finished run would (a captured run included); later calls replace it where it sits. `false` when the
    /// ticket is not the running execution.
    pub fn publish_stream(&mut self, ticket: &ExecutionTicket, result: Arc<CompactResult>) -> bool {
        let Some(exec) = self.exec.as_mut().filter(|exec| exec.id == ticket.execution_id) else { return false };
        let (capture, first) = (exec.capture, !exec.streamed);
        exec.streamed = true;
        let base_sql = self.pending_base_sql.clone().or_else(|| self.last_executed_sql.clone()).unwrap_or_default();
        let mut set = ResultSet::from_shared(result);
        set.source_statement = Some("MONITOR".to_string());
        let mut displayed = Displayed::from_sets(vec![set], &base_sql);
        if !first {
            if let Some(old) = self.displayed() {
                displayed.revision = old.revision;
            }
        }
        self.place(displayed, &base_sql, capture && first);
        true
    }

    /// The id of the running execution when it is a live stream (MONITOR) that has published.
    pub fn streaming_execution_id(&self) -> Option<&str> {
        self.exec.as_ref().filter(|exec| exec.streamed).map(|exec| exec.id.as_str())
    }

    fn matches(&self, execution_id: &str) -> bool {
        self.exec.as_ref().is_some_and(|exec| exec.id == execution_id)
    }

    /// `applyBatchSqlProgress` (`QS:~400-415`).
    pub fn progress(&mut self, ticket: &ExecutionTicket, progress: &QueryBatchProgress, t: Translate) {
        if !self.matches(&ticket.execution_id) || progress.execution_id != ticket.execution_id {
            return;
        }
        let Some(batch) = self.batch.as_mut() else { return };
        if progress.statement_index >= batch.items.len() {
            return;
        }
        if progress.completed > 1 {
            for index in 0..progress.completed - 1 {
                if let Some(item) = batch.items.get_mut(index) {
                    if matches!(item.status, BatchStatus::Pending | BatchStatus::Running) {
                        item.status = BatchStatus::Success;
                    }
                }
            }
        }
        let item = &mut batch.items[progress.statement_index];
        item.status = if progress.success { BatchStatus::Success } else { BatchStatus::Error };
        item.execution_time_ms = Some(progress.execution_time_ms);
        item.affected_rows = Some(progress.affected_rows);
        item.error_code = progress.error.as_ref().map(|error| error.code().to_string());
        item.error_category = progress.error.as_ref().and_then(backend_error_category);
        item.error = progress.error.as_ref().map(|error| translate_structured_backend_error(t, error, None));
        batch.count_completed();
        if (progress.success || batch.continue_on_error) && progress.completed < progress.total {
            if let Some(next) = batch.items.get_mut(progress.completed) {
                if next.status == BatchStatus::Pending {
                    next.status = BatchStatus::Running;
                }
            }
        }
    }

    /// The execution's answer. `false` means it was dropped (stale) or its result was discarded in
    /// favour of a restored run; `true` means a result is now displayed.
    pub fn finish(&mut self, ticket: &ExecutionTicket, outcome: Outcome, t: Translate) -> bool {
        let Some(exec) = self.exec.as_ref().filter(|exec| exec.id == ticket.execution_id) else { return false };
        let (capture, cancelling, refresh) = (exec.capture && !exec.streamed, exec.cancelling, exec.refresh);
        let base_sql = self.pending_base_sql.take().or_else(|| self.last_executed_sql.clone()).unwrap_or_default();
        let resume = self.resume.take();
        let produced = match outcome {
            Outcome::Results(sets) => {
                let sets = match resume {
                    Some((previous, start)) => merge_resumed_sets(previous, sets, start),
                    None => sets,
                };
                self.reconcile_batch(&sets, t);
                // `QS:6616`: a cancelled execution that kept a run puts the run back and drops the answer.
                if capture && cancelling && self.restore_pending() {
                    false
                } else {
                    let mut displayed = Displayed::from_sets(sets, &base_sql);
                    if refresh && !capture {
                        self.keep_refreshed_identity(&mut displayed);
                    }
                    self.place(displayed, &base_sql, capture);
                    true
                }
            }
            Outcome::Error(set) => self.finish_error(set, &base_sql, capture, cancelling, false),
            Outcome::Undispatched(set) => self.finish_error(set, &base_sql, capture, cancelling, true),
        };
        self.end_execution(cancelling, true);
        produced
    }

    fn finish_error(
        &mut self,
        set: ResultSet,
        base_sql: &str,
        capture: bool,
        cancelling: bool,
        undispatched: bool,
    ) -> bool {
        self.fail_batch(&set, cancelling);
        // `QS:6834-6838`
        if capture && (cancelling || undispatched) && self.restore_pending() {
            return false;
        }
        // The error replaces the result; with a pinned run active it lands in a new run (`capture`).
        self.place(Displayed::from_sets(vec![set], base_sql), base_sql, capture);
        true
    }

    /// A refresh answer replaces the displayed result in place: the group keeps its active set
    /// (`preservedResultIndex`, `QS:312-315`; an error set still wins, `QS:6676-6679`) and the
    /// grid revision stays (`executeTabSql` does not re-key the `DataGrid`; only
    /// `executeCurrentSql` does, `QS:4711`).
    fn keep_refreshed_identity(&self, displayed: &mut Displayed) {
        let Some(old) = self.displayed() else { return };
        let has_error = displayed.sets.iter().any(|set| set.is_error);
        if displayed.sets.len() > 1 && old.sets.len() > 1 && !has_error && old.active < displayed.sets.len() {
            displayed.active = old.active;
        }
        displayed.revision = old.revision;
    }

    /// `syncDisplayedResultRun(tab, sql, captureNewRun)` (`QS:2057-2066`) after the result is assigned.
    fn place(&mut self, displayed: Displayed, base_sql: &str, capture: bool) {
        self.result_base_sql = Some(base_sql.to_string());
        // A new result: an evicted one it replaces is gone from the cache too (`clearResultPayload`), and
        // the result counts as just accessed (`touchResult`).
        self.reset_tab_cache();
        self.accessed_at = now_ms();
        if capture {
            self.capture(displayed, base_sql.to_string());
        } else if let Some(id) = self.active_run {
            if let Some(run) = self.runs.iter_mut().find(|run| run.id == id) {
                run.put_payload(displayed);
                run.sql = base_sql.to_string();
            }
        } else if self.auto_keep {
            self.capture(displayed, base_sql.to_string());
        } else {
            self.current = Some(displayed);
        }
    }

    /// The `finally` of `executeTabSql` (`QS:6880-6905`): settle the batch, copy it to the displayed
    /// result, and leave the executing state.
    fn end_execution(&mut self, cancelled: bool, attach_batch: bool) {
        self.resume = None;
        self.finish_batch(cancelled);
        if attach_batch {
            let batch = self.batch.clone();
            if let Some(displayed) = self.displayed_mut() {
                displayed.batch = batch;
            }
        }
        self.exec = None;
        self.pending_base_sql = None;
    }

    // ---- cancelling ----

    /// `cancelTabExecution` before the request goes out: `canCancelQueryExecution` and `isCancelling = true`.
    pub fn cancel_requested(&mut self, ticket_id: &str) -> bool {
        match self.exec.as_mut() {
            Some(exec) if exec.id == ticket_id && !exec.cancelling => {
                exec.cancelling = true;
                true
            }
            _ => false,
        }
    }

    /// `cancelTabExecution` after `cancel_query` answered (`QS:7322-7352`).
    pub fn cancel_resolved(&mut self, ticket_id: &str, outcome: CancelOutcome) {
        if !self.matches(ticket_id) {
            return;
        }
        match outcome {
            CancelOutcome::Acknowledged => {}
            CancelOutcome::Declined => {
                let restored = self.restore_pending();
                self.end_execution(false, !restored);
            }
            CancelOutcome::Failed(set) => {
                self.fail_batch(&set, false);
                let restored = self.restore_pending();
                if !restored {
                    // `setErrorResult`
                    self.replace_displayed(set);
                }
                self.end_execution(false, !restored);
            }
        }
    }

    /// `clearAcknowledgedCancelIfStillRunning` (`QS:4658`), run when the backend acknowledged the
    /// cancel but the execution never answered.
    pub fn settle_cancel(&mut self, ticket_id: &str, t: Translate) {
        let cancelling = self.exec.as_ref().is_some_and(|exec| exec.id == ticket_id && exec.cancelling);
        if !cancelling {
            return;
        }
        let restored = self.restore_pending();
        if !restored {
            let message = crate::i18n::backend_errors::translate_backend_error(t, "Query canceled");
            self.replace_displayed(ResultSet::error_result(&message, None));
        }
        self.end_execution(true, !restored);
    }

    /// `current.result = errorResult; results = undefined`: the error becomes the displayed result.
    fn replace_displayed(&mut self, set: ResultSet) {
        let base = self.result_base_sql.clone().unwrap_or_default();
        let mut displayed = Displayed::from_sets(vec![set], &base);
        displayed.batch = self.batch.clone();
        self.reset_tab_cache();
        self.accessed_at = now_ms();
        match self.active_run {
            Some(id) => {
                if let Some(run) = self.runs.iter_mut().find(|run| run.id == id) {
                    run.put_payload(displayed);
                }
            }
            None => self.current = Some(displayed),
        }
    }

    // ---- batch bookkeeping ----

    /// `reconcileBatchSqlResults` (`QS:~425`).
    fn reconcile_batch(&mut self, sets: &[ResultSet], t: Translate) {
        let Some(batch) = self.batch.as_mut() else { return };
        let mut fallback_index = 0usize;
        for set in sets {
            let statement_index = set.statement_index.unwrap_or(fallback_index);
            fallback_index = fallback_index.max(statement_index + 1);
            let Some(item) = batch.items.get_mut(statement_index) else { continue };
            item.status = if set.is_error { BatchStatus::Error } else { BatchStatus::Success };
            item.execution_time_ms = Some(set.result.execution_time_ms);
            item.affected_rows = Some(set.result.affected_rows);
            item.error_code = set.is_error.then(|| set.error.as_ref().map(|error| error.code().to_string())).flatten();
            item.error_category = set.is_error.then(|| set.error.as_ref().and_then(backend_error_category)).flatten();
            item.error = set.is_error.then(|| match &set.error {
                Some(error) => translate_structured_backend_error(t, error, Some(&set.error_text())),
                None => set.error_text(),
            });
        }
        batch.count_completed();
    }

    /// `failBatchSqlExecution` (`QS:~445`).
    fn fail_batch(&mut self, set: &ResultSet, cancelled: bool) {
        let Some(batch) = self.batch.as_mut() else { return };
        let position = batch
            .items
            .iter()
            .position(|item| item.status == BatchStatus::Running)
            .or_else(|| batch.items.iter().position(|item| item.status == BatchStatus::Pending));
        let Some(position) = position else { return };
        let item = &mut batch.items[position];
        if cancelled {
            item.status = BatchStatus::Cancelled;
            item.error_code = None;
            item.error_category = None;
            item.error = None;
        } else {
            item.status = BatchStatus::Error;
            item.error_code = set.error.as_ref().map(|error| error.code().to_string());
            item.error_category = set.error.as_ref().and_then(backend_error_category);
            item.error = Some(set.error_text());
        }
        batch.count_completed();
    }

    /// `finishBatchSqlExecution` (`QS:~455`).
    fn finish_batch(&mut self, cancelled: bool) {
        let Some(batch) = self.batch.as_mut() else { return };
        if cancelled {
            let cancelled_error = batch.items.iter().rposition(|item| {
                item.status == BatchStatus::Error
                    && (item.error_code.as_deref() == Some("DBX-JDBC-2003")
                        || item
                            .error
                            .as_deref()
                            .is_some_and(|text| text.to_lowercase().contains("cancel") || text.contains("取消")))
            });
            if let Some(position) = cancelled_error {
                batch.items[position].status = BatchStatus::Cancelled;
                batch.items[position].error = None;
            }
        }
        let mut marked_cancelled = false;
        for item in &mut batch.items {
            if item.status == BatchStatus::Running && cancelled && !marked_cancelled {
                item.status = BatchStatus::Cancelled;
                marked_cancelled = true;
            } else if matches!(item.status, BatchStatus::Running | BatchStatus::Pending) {
                item.status = BatchStatus::Skipped;
            }
        }
        batch.count_completed();
    }

    // ---- runs ----

    /// `captureDisplayedResultRun` (`QS:1898-1962`): the displayed result becomes the newest run.
    fn capture(&mut self, mut displayed: Displayed, sql: String) {
        let sequence = self.runs.iter().map(|run| run.sequence).max().unwrap_or(0) + 1;
        let id = self.next_run_id;
        self.next_run_id += 1;
        displayed.batch = self.batch.clone();
        self.runs.push(ResultRun {
            id,
            uid: uuid::Uuid::new_v4().to_string(),
            title: format!("Run {sequence}"),
            sequence,
            sql,
            created_at: now_ms(),
            pinned: false,
            displayed,
            loaded: true,
            cache: CacheMeta { key: None, state: Some(ResultCacheState::Memory), evicted: false },
            saved_active_index: None,
        });
        self.active_run = Some(id);
        self.current = None;
    }

    /// `projectResultRun` (`QS:1584`): the run becomes the displayed result. A run whose payload is in
    /// the cache becomes active at once and asks for it ([`Self::take_active_load_request`]).
    fn project(&mut self, id: u64) -> bool {
        let Some(run) = self.runs.iter().find(|run| run.id == id) else { return false };
        self.result_base_sql = Some(run.displayed.base_sql.clone());
        self.batch = run.displayed.batch.clone();
        self.active_load_requested = !run.loaded;
        self.active_run = Some(id);
        self.current = None;
        self.accessed_at = now_ms();
        true
    }

    /// `restorePendingResultRun` (`QS:1631`).
    fn restore_pending(&mut self) -> bool {
        let Some(id) = self.exec.as_mut().and_then(|exec| exec.restore_run.take()) else { return false };
        self.project(id)
    }

    /// `clearResultPayload`: the displayed result goes; runs and the base SQL stay. Its cache row, if it
    /// was evicted, goes too (`QS:1503-1505`).
    fn clear_payload(&mut self) {
        self.current = None;
        self.active_run = None;
        self.batch = None;
        self.active_load_requested = false;
        self.reset_tab_cache();
    }

    /// Forgets the tab-level cache state; its row is queued for deletion.
    fn reset_tab_cache(&mut self) {
        if let Some(key) = self.tab_cache.key.take() {
            self.pending_deletes.push(key);
        }
        self.tab_cache = CacheMeta::default();
    }

    /// `setActiveResultRun` (`QS:1679`).
    pub fn select_run(&mut self, id: u64) -> bool {
        self.project(id)
    }

    /// `toggleResultRunPinned` (`QS:1691`): the new pinned state, or `None` for an unknown run.
    pub fn toggle_run_pinned(&mut self, id: u64) -> Option<bool> {
        let run = self.runs.iter_mut().find(|run| run.id == id)?;
        run.pinned = !run.pinned;
        Some(run.pinned)
    }

    /// `unpinAllResultRuns`: how many runs changed.
    pub fn unpin_all(&mut self) -> usize {
        let mut changed = 0;
        for run in self.runs.iter_mut().filter(|run| run.pinned) {
            run.pinned = false;
            changed += 1;
        }
        changed
    }

    /// Context menu: "Unpin all" is disabled without pins (`CA:1075`).
    pub fn can_unpin_all(&self) -> bool {
        self.runs.iter().any(|run| run.pinned)
    }

    /// Context menu: "Close others" is disabled with one run or none (`CA:1082`).
    pub fn can_close_other_runs(&self) -> bool {
        self.runs.len() > 1
    }

    /// Context menu: "Close to the left" is disabled on the first run (`CA:1088`).
    pub fn can_close_runs_left(&self, id: u64) -> bool {
        self.run_position(id).is_some_and(|index| index > 0)
    }

    /// Context menu: "Close to the right" is disabled on the last run (`CA:1094`).
    pub fn can_close_runs_right(&self, id: u64) -> bool {
        self.run_position(id).is_some_and(|index| index + 1 < self.runs.len())
    }

    fn run_position(&self, id: u64) -> Option<usize> {
        self.runs.iter().position(|run| run.id == id)
    }

    /// `closeOtherResultRuns` (`QS:1708`): the kept run becomes active first.
    pub fn close_other_runs(&mut self, id: u64) -> bool {
        if self.run_position(id).is_none() || self.runs.len() <= 1 {
            return false;
        }
        if !self.project(id) {
            return false;
        }
        let others: Vec<u64> = self.runs.iter().filter(|run| run.id != id).map(|run| run.id).collect();
        for other in others {
            self.remove_run(other);
        }
        true
    }

    /// `closeResultRunsToLeft` (`QS:1723`).
    pub fn close_runs_left(&mut self, id: u64) -> bool {
        let Some(index) = self.run_position(id).filter(|index| *index > 0) else { return false };
        if !self.project(id) {
            return false;
        }
        let doomed: Vec<u64> = self.runs[..index].iter().map(|run| run.id).collect();
        for run in doomed {
            self.remove_run(run);
        }
        true
    }

    /// `closeResultRunsToRight` (`QS:1736`).
    pub fn close_runs_right(&mut self, id: u64) -> bool {
        let Some(index) = self.run_position(id).filter(|index| index + 1 < self.runs.len()) else { return false };
        if !self.project(id) {
            return false;
        }
        let doomed: Vec<u64> = self.runs[index + 1..].iter().map(|run| run.id).collect();
        for run in doomed {
            self.remove_run(run);
        }
        true
    }

    /// `removeResultRun` (`QS:1749`): removing the active run activates its neighbour, or clears
    /// the display when it was the last.
    pub fn remove_run(&mut self, id: u64) -> bool {
        let Some(index) = self.run_position(id) else { return false };
        let was_active = self.active_run == Some(id);
        let removed = self.runs.remove(index);
        // `QS:1763`: the run's cache row goes with it.
        if let Some(key) = removed.cache.key {
            self.pending_deletes.push(key);
        }
        if let Some(exec) = self.exec.as_mut() {
            if exec.restore_run == Some(id) {
                exec.restore_run = None;
            }
        }
        if !was_active {
            return true;
        }
        if self.runs.is_empty() {
            self.clear_payload();
        } else {
            let neighbour = index.min(self.runs.len() - 1);
            let next = self.runs[neighbour].id;
            self.project(next);
        }
        true
    }

    // ---- closing ----

    /// `canCloseQueryResult` (`CA:522`): the close button next to the pin; an evicted result counts.
    pub fn can_close_result(&self) -> bool {
        !self.is_executing() && self.active_run.is_none() && (self.current.is_some() || self.tab_cache.evicted)
    }

    /// `closeQueryResult` (`QS:1783`): with an active run it removes that run.
    pub fn close_result(&mut self) -> bool {
        if self.is_executing() {
            return false;
        }
        if let Some(id) = self.active_run {
            return self.remove_run(id);
        }
        if self.current.is_none() && !self.tab_cache.evicted {
            return false;
        }
        self.clear_payload();
        true
    }

    /// What a change of database, catalog or connection clears (`updateDatabase` & co.,
    /// `QS:4461-4535`): `clearResultPayload` plus `lastExecutedSql` and `resultBaseSql`. The runs
    /// stay, and an execution in flight still answers (Vue gates neither).
    pub fn clear_target_payload(&mut self) {
        self.clear_payload();
        self.last_executed_sql = None;
        self.result_base_sql = None;
    }

    /// `clearQueryResults` (`QS:1797`, the `Mod+W` contract): drop the display and every run. It is
    /// `false` while executing and when there is nothing to clear.
    pub fn clear(&mut self) -> bool {
        if self.is_executing() || (self.current.is_none() && self.runs.is_empty() && !self.tab_cache.evicted) {
            return false;
        }
        // `clearResultRunSnapshots` (`QS:1535-1540`): every run's cache row goes.
        let keys: Vec<String> = self.runs.drain(..).filter_map(|run| run.cache.key).collect();
        self.pending_deletes.extend(keys);
        self.clear_payload();
        true
    }

    // ---- result sets ----

    /// `setActiveResultIndex` (`QS:7381`).
    pub fn select_result(&mut self, index: usize) -> bool {
        let Some(displayed) = self.displayed_mut() else { return false };
        if displayed.sets.len() <= 1 || index >= displayed.sets.len() {
            return false;
        }
        displayed.active = index;
        displayed.total_rows = None;
        true
    }

    /// `focusSqlServerDataResult` (`useSqlExecution.ts:360-368`). The caller applies it for SQL
    /// Server connections only. When the store picked the `server_message` pseudo-result, focus
    /// the first real data result, or the message itself when there is none.
    pub fn focus_sqlserver_data_result(&mut self) -> bool {
        let Some(displayed) = self.displayed() else { return false };
        if displayed.sets.len() <= 1 {
            return false;
        }
        let Some(message_index) = displayed.sets.iter().position(|set| set.server_message) else { return false };
        if !displayed.sets.get(displayed.active).is_some_and(|set| set.server_message) {
            return false;
        }
        let data_index =
            displayed.sets.iter().position(|set| !set.server_message && !set.is_error && set.has_columns());
        self.select_result(data_index.unwrap_or(message_index))
    }

    // ---- result runtime cache (P2.7 Task 7) ----

    /// `tab.resultCacheKey` / `resultCacheState` / `resultEvicted`.
    pub fn tab_cache(&self) -> &CacheMeta {
        &self.tab_cache
    }

    /// `tab.resultAccessedAt` (ms; 0 before any result).
    pub fn accessed_at(&self) -> i64 {
        self.accessed_at
    }

    /// `touchResult(tab)` on activation: the result counts as just used.
    pub fn touch(&mut self) {
        if self.displayed().is_some() {
            self.accessed_at = now_ms();
        }
    }

    /// The rows of the displayed result (shared), for the size estimate off the foreground thread.
    pub fn displayed_results(&self) -> Vec<Arc<CompactResult>> {
        self.displayed().map(Displayed::results).unwrap_or_default()
    }

    /// `estimateQueryResultsBytes(tab.result, tab.results)` of the displayed result. It walks every cell;
    /// the workspace runs it on the runtime over [`Self::displayed_results`].
    pub fn estimated_bytes(&self) -> u64 {
        crate::tabs::result_cache::estimate_sets_bytes(&self.displayed_results())
    }

    /// Cache rows that stopped holding anything shown (a removed run, a cleared result): the surface
    /// deletes them.
    pub fn take_pending_deletes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_deletes)
    }

    /// The active run, when it became active without its payload and has a cache row to read it from.
    pub fn take_active_load_request(&mut self) -> Option<u64> {
        if !std::mem::take(&mut self.active_load_requested) {
            return None;
        }
        let id = self.active_run?;
        self.runs.iter().find(|run| run.id == id && !run.loaded && run.cache.key.is_some()).map(|run| run.id)
    }

    /// The runs other than the active one that still hold their payload (`evictInactiveResultRunPayloads`).
    pub fn inactive_run_payloads(&self) -> Vec<&ResultRun> {
        self.runs.iter().filter(|run| Some(run.id) != self.active_run && run.loaded).collect()
    }

    /// The active run, while its payload is in memory.
    pub fn active_loaded_run(&self) -> Option<&ResultRun> {
        let id = self.active_run?;
        self.runs.iter().find(|run| run.id == id && run.loaded)
    }

    /// `persistResultRun` set the run's key before writing (`QS:1851-1853`).
    pub fn mark_run_persisted(&mut self, id: u64, key: String) {
        if let Some(run) = self.runs.iter_mut().find(|run| run.id == id) {
            run.cache.key = Some(key);
            if run.loaded {
                run.cache.state = Some(ResultCacheState::Memory);
            }
        }
    }

    /// The write of run `id` succeeded: its payload leaves memory (`clearResultRunPayload(run, { evicted:
    /// true })`), unless the run became active, was removed, or holds another payload meanwhile
    /// (`QS:1882-1886`). The dropped payload is returned so the caller frees it where it chooses.
    pub fn mark_run_evicted(&mut self, id: u64, key: String, identity: &PayloadIdentity) -> Option<Displayed> {
        if self.active_run == Some(id) {
            return None;
        }
        let run = self.runs.iter_mut().find(|run| run.id == id && run.loaded)?;
        if run.displayed.identity() != *identity {
            return None;
        }
        let payload = run.take_payload();
        run.cache = CacheMeta { key: Some(key), state: Some(ResultCacheState::Disk), evicted: true };
        Some(payload)
    }

    /// `restoreResultRunPayload` (`QS:1642-1676`): the payload read back for run `id`. Ignored when the run
    /// is gone or already holds a payload.
    pub fn restore_run_payload(&mut self, id: u64, displayed: Displayed) -> bool {
        let Some(run) = self.runs.iter_mut().find(|run| run.id == id && !run.loaded) else { return false };
        run.put_payload(displayed);
        if self.active_run == Some(id) {
            self.result_base_sql = Some(
                self.runs
                    .iter()
                    .find(|run| run.id == id)
                    .map_or_else(String::new, |run| run.displayed.base_sql.clone()),
            );
            self.accessed_at = now_ms();
        }
        true
    }

    /// The cache had no usable row for run `id` (`tabs.missingResultRun`).
    pub fn mark_run_missing(&mut self, id: u64) {
        if let Some(run) = self.runs.iter_mut().find(|run| run.id == id && !run.loaded) {
            run.cache.state = Some(ResultCacheState::Missing);
        }
    }

    /// `evictCachedResult` (`QS:2148-2163`) after its write succeeded: the displayed result leaves memory,
    /// unless an execution started or another payload is shown meanwhile (`canEvict`). An active run's
    /// payload leaves with it (its own row keeps it too). The dropped payload is returned.
    pub fn evict_displayed(&mut self, key: String, identity: &PayloadIdentity) -> Option<Displayed> {
        if self.is_executing() || self.displayed().map(Displayed::identity).as_ref() != Some(identity) {
            return None;
        }
        let payload = match self.active_run {
            Some(id) => self.runs.iter_mut().find(|run| run.id == id)?.take_payload(),
            None => self.current.take()?,
        };
        self.tab_cache = CacheMeta { key: Some(key), state: Some(ResultCacheState::Disk), evicted: true };
        Some(payload)
    }

    /// `restoreCachedResultPayload` (`QS:7508-7557`): the evicted result read back. Ignored unless the tab
    /// is still evicted and idle (a new run supersedes the read).
    pub fn restore_displayed(&mut self, displayed: Displayed) -> bool {
        if !self.tab_cache.evicted || self.is_executing() {
            return false;
        }
        match self.active_run {
            Some(id) => {
                let Some(run) = self.runs.iter_mut().find(|run| run.id == id) else { return false };
                if !run.loaded {
                    run.put_payload(displayed);
                }
                self.result_base_sql =
                    self.runs.iter().find(|run| run.id == id).map(|run| run.displayed.base_sql.clone());
            }
            None => {
                self.result_base_sql = Some(displayed.base_sql.clone());
                self.batch = None;
                self.current = Some(displayed);
            }
        }
        self.tab_cache.evicted = false;
        self.tab_cache.state = Some(ResultCacheState::Memory);
        self.accessed_at = now_ms();
        true
    }

    /// `resultCacheState = "missing"` (`QS:7630`): the evicted result could not be read back.
    pub fn mark_displayed_missing(&mut self) {
        if self.tab_cache.evicted {
            self.tab_cache.state = Some(ResultCacheState::Missing);
        }
    }

    /// `resultEvicted = false` before the re-execution of a missing result (`QS:7633`).
    pub fn clear_evicted(&mut self) {
        self.tab_cache.evicted = false;
    }

    /// Every cache row this tab's results own (the tab's and each run's).
    pub fn cache_keys(&self) -> Vec<String> {
        self.tab_cache.key.iter().cloned().chain(self.runs.iter().filter_map(|run| run.cache.key.clone())).collect()
    }

    /// Closing the tab: every payload is dropped from the model and returned (the caller frees them and
    /// gives the pages back), every run goes.
    pub fn take_all_payloads(&mut self) -> Vec<Displayed> {
        let mut payloads: Vec<Displayed> = self.current.take().into_iter().collect();
        payloads.extend(self.runs.drain(..).filter(|run| run.loaded).map(|run| run.displayed));
        self.active_run = None;
        self.batch = None;
        self.tab_cache = CacheMeta::default();
        self.pending_deletes.clear();
        self.active_load_requested = false;
        payloads
    }

    /// `resultRuns`, `activeResultRunId`, `resultAutoSave`, `resultEvicted` and `resultCacheKey` as the
    /// open-tabs payload writes them (`OTP:196-214`).
    pub fn persisted(&self) -> PersistedResults {
        let active = self.active_run.and_then(|id| self.runs.iter().find(|run| run.id == id));
        PersistedResults {
            runs: self
                .runs
                .iter()
                .map(|run| SavedResultRun {
                    id: run.uid.clone(),
                    title: run.title.clone(),
                    sequence: run.sequence,
                    sql: run.sql.clone(),
                    created_at: run.created_at,
                    pinned: run.pinned,
                    active_result_index: run.active_result_index(),
                    result_cache_key: run.cache.key.clone(),
                    result_evicted: run.cache.evicted,
                })
                .collect(),
            active_run_id: active.map(|run| run.uid.clone()),
            auto_save: self.auto_keep_set.then_some(self.auto_keep),
            evicted: self.tab_cache.evicted,
            cache_key: if self.tab_cache.evicted { self.tab_cache.key.clone() } else { None },
        }
    }

    /// `restoreOpenTabsArray` for the result fields (`OTP:239-268`): the runs come back without their
    /// payload (state `Disk` when they have a key), the tab's evicted result likewise; nothing is read here.
    /// Only before anything ran in this tab.
    pub fn restore_persisted(&mut self, saved: &PersistedResults) {
        self.runs = saved
            .runs
            .iter()
            .map(|run| {
                let id = self.next_run_id;
                self.next_run_id += 1;
                ResultRun {
                    id,
                    uid: run.id.clone(),
                    title: run.title.clone(),
                    sequence: run.sequence,
                    sql: run.sql.clone(),
                    created_at: run.created_at,
                    pinned: run.pinned,
                    displayed: Displayed::from_sets(Vec::new(), &run.sql),
                    loaded: false,
                    cache: CacheMeta {
                        key: run.result_cache_key.clone(),
                        state: run.result_cache_key.as_ref().map(|_| ResultCacheState::Disk),
                        evicted: run.result_evicted,
                    },
                    saved_active_index: run.active_result_index,
                }
            })
            .collect();
        let active = saved
            .active_run_id
            .as_ref()
            .and_then(|uid| self.runs.iter().find(|run| run.uid == *uid))
            .or_else(|| self.runs.first())
            .map(|run| run.id);
        self.active_run = active;
        self.current = None;
        if let Some(auto_save) = saved.auto_save {
            self.auto_keep = auto_save;
            self.auto_keep_set = true;
        }
        self.tab_cache = CacheMeta {
            key: saved.cache_key.clone(),
            state: saved.cache_key.as_ref().map(|_| ResultCacheState::Disk),
            evicted: saved.evicted,
        };
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Weak;

    use serde_json::{json, Value};

    use super::*;

    fn t(key: &str, _: &[(&str, &str)]) -> String {
        key.to_string()
    }

    fn data(value: i64) -> ResultSet {
        let result: QueryResult = serde_json::from_value(
            json!({ "columns": ["x"], "rows": [[value]], "affected_rows": 0, "execution_time_ms": 3 }),
        )
        .unwrap();
        ResultSet::new(result)
    }

    fn statement(value: Option<i64>, index: usize) -> ResultSet {
        let mut set = match value {
            Some(value) => data(value),
            None => ResultSet::new(
                serde_json::from_value(
                    json!({ "columns": [], "rows": [], "affected_rows": 3, "execution_time_ms": 3 }),
                )
                .unwrap(),
            ),
        };
        set.statement_index = Some(index);
        set
    }

    fn error(message: &str) -> ResultSet {
        ResultSet::error_result(message, None)
    }

    /// One whole execution: `begin`, then `finish` with the answer.
    fn run(results: &mut QueryResults, sql: &str, new_result: bool, sets: Vec<ResultSet>) -> bool {
        let ticket = results.begin(sql, new_result, None);
        results.finish(&ticket, Outcome::Results(sets), &t)
    }

    fn first_cell(displayed: &Displayed) -> Value {
        displayed.active_set().unwrap().result.rows.value(0, 0).expect("a first cell")
    }

    fn titles(results: &QueryResults) -> Vec<&str> {
        results.runs().iter().map(|run| run.title.as_str()).collect()
    }

    /// FB1, `QS:5633-5725`: with auto-keep off a re-run replaces the result and never adds a run.
    #[test]
    fn five_plain_runs_leave_one_result() {
        let mut results = QueryResults::new(false);
        for n in 1..=5 {
            assert!(run(&mut results, &format!("select {n}"), false, vec![data(n)]));
        }
        assert!(results.runs().is_empty());
        assert_eq!(results.active_run(), None);
        let displayed = results.displayed().unwrap();
        assert_eq!(displayed.sets.len(), 1);
        assert_eq!(first_cell(displayed), json!(5));
        assert_eq!(results.base_sql(), Some("select 5"));
        assert_eq!(results.last_executed_sql(), Some("select 5"));
    }

    /// `QS:1992-2004` + `:1898-1962`: turning auto-keep on captures the displayed result as Run 1.
    #[test]
    fn auto_keep_appends_runs() {
        let mut results = QueryResults::new(false);
        run(&mut results, "select 1", false, vec![data(1)]);
        assert!(results.toggle_auto_keep());
        assert_eq!(titles(&results), ["Run 1"]);
        assert_eq!(results.runs()[0].sql, "select 1");
        for n in 2..=5 {
            run(&mut results, &format!("select {n}"), false, vec![data(n)]);
        }
        assert_eq!(titles(&results), ["Run 1", "Run 2", "Run 3", "Run 4", "Run 5"]);
        assert_eq!(results.active_run(), Some(results.runs()[4].id));
        assert_eq!(first_cell(results.displayed().unwrap()), json!(5));
        assert_eq!(first_cell(&results.runs()[0].displayed), json!(1));
        assert_eq!(results.runs()[2].sql, "select 3");
    }

    /// `syncDisplayedResultRun` `QS:2063`: auto-keep on before anything ran captures every result.
    #[test]
    fn auto_keep_on_before_first_run_captures_each_result() {
        let mut results = QueryResults::new(false);
        assert!(results.toggle_auto_keep());
        assert!(results.runs().is_empty());
        run(&mut results, "select 1", false, vec![data(1)]);
        run(&mut results, "select 2", false, vec![data(2)]);
        assert_eq!(titles(&results), ["Run 1", "Run 2"]);
        // Off again: the active run is refreshed in place (`syncActiveResultRunFromDisplayed`).
        assert!(!results.toggle_auto_keep());
        run(&mut results, "select 3", false, vec![data(3)]);
        assert_eq!(titles(&results), ["Run 1", "Run 2"]);
        assert_eq!(results.runs()[1].sql, "select 3");
        assert_eq!(first_cell(&results.runs()[1].displayed), json!(3));
    }

    /// `defaultAutoKeepResults` seeds the per-tab flag (`QS:1035`).
    #[test]
    fn default_auto_keep_setting_seeds_the_tab() {
        let mut results = QueryResults::new(true);
        run(&mut results, "select 1", false, vec![data(1)]);
        run(&mut results, "select 2", false, vec![data(2)]);
        assert_eq!(titles(&results), ["Run 1", "Run 2"]);
    }

    /// `QS:5633-5716`: "run in new result" keeps the displayed result as Run 1, then the new one is Run 2.
    #[test]
    fn run_in_new_result_captures_previous_then_new() {
        let mut results = QueryResults::new(false);
        run(&mut results, "select 1", false, vec![data(1)]);
        run(&mut results, "select 2", true, vec![data(2)]);
        assert_eq!(titles(&results), ["Run 1", "Run 2"]);
        assert_eq!(results.runs()[0].sql, "select 1");
        assert_eq!(first_cell(&results.runs()[0].displayed), json!(1));
        assert_eq!(results.active_run(), Some(results.runs()[1].id));
        // A following plain Run refreshes Run 2 in place.
        run(&mut results, "select 3", false, vec![data(3)]);
        assert_eq!(titles(&results), ["Run 1", "Run 2"]);
        assert_eq!(results.runs()[1].sql, "select 3");
        assert_eq!(first_cell(results.displayed().unwrap()), json!(3));
        assert_eq!(first_cell(&results.runs()[0].displayed), json!(1));
        run(&mut results, "select 4", true, vec![data(4)]);
        assert_eq!(titles(&results), ["Run 1", "Run 2", "Run 3"]);
    }

    /// `QS:5643-5654` and `:1691`.
    #[test]
    fn pinned_run_is_never_replaced() {
        let mut results = QueryResults::new(false);
        run(&mut results, "select 1", false, vec![data(1)]);
        run(&mut results, "select 2", true, vec![data(2)]);
        let (run_1, run_2) = (results.runs()[0].id, results.runs()[1].id);
        assert_eq!(results.toggle_run_pinned(run_2), Some(true));

        let pinned_rows = Arc::as_ptr(&results.runs()[1].displayed.sets[0].result);
        // Active pinned + an unpinned run: the plain Run refreshes the unpinned one.
        let ticket = results.begin("select 3", false, None);
        assert_eq!(ticket.reuses_run(), Some(run_1));
        assert!(!ticket.captures_new_run());
        assert!(results.finish(&ticket, Outcome::Results(vec![data(3)]), &t));
        assert_eq!(titles(&results), ["Run 1", "Run 2"]);
        assert_eq!(results.runs()[0].sql, "select 3");
        assert_eq!(first_cell(&results.runs()[0].displayed), json!(3));
        assert_eq!(results.active_run(), Some(run_1));
        assert_eq!(Arc::as_ptr(&results.runs()[1].displayed.sets[0].result), pinned_rows);

        // Back on the pinned run, with every run pinned the plain Run appends a new run.
        assert!(results.select_run(run_2));
        assert_eq!(results.base_sql(), Some("select 2"));
        results.toggle_run_pinned(run_1);
        run(&mut results, "select 4", false, vec![data(4)]);
        assert_eq!(titles(&results), ["Run 1", "Run 2", "Run 3"]);
        assert_eq!(results.runs()[2].sql, "select 4");
        assert_eq!(Arc::as_ptr(&results.runs()[1].displayed.sets[0].result), pinned_rows);
        assert!(results.runs()[0].pinned && results.runs()[1].pinned && !results.runs()[2].pinned);
    }

    /// `QS:4625-4638` and `:6820-6870`.
    #[test]
    fn error_replaces_result_and_respects_pins() {
        let mut results = QueryResults::new(false);
        run(&mut results, "select 1", false, vec![data(1)]);
        let ticket = results.begin("select * from nope", false, None);
        assert!(results.finish(&ticket, Outcome::Error(error("no such table")), &t));
        assert!(results.runs().is_empty());
        let set = results.displayed().unwrap().active_set().unwrap();
        assert!(set.is_error);
        assert_eq!(set.result.columns, ["Error"]);
        assert_eq!(set.result.rows.value(0, 0), Some(json!("no such table")));
        run(&mut results, "select 2", false, vec![data(2)]);
        assert!(!results.displayed().unwrap().active_set().unwrap().is_error);

        // With an active pinned run (and no unpinned one) the error lands in a new run.
        let mut pinned = QueryResults::new(false);
        run(&mut pinned, "select 1", false, vec![data(1)]);
        run(&mut pinned, "select 2", true, vec![data(2)]);
        for id in pinned.runs().iter().map(|run| run.id).collect::<Vec<_>>() {
            pinned.toggle_run_pinned(id);
        }
        let ticket = pinned.begin("select * from nope", false, None);
        assert!(pinned.finish(&ticket, Outcome::Error(error("no such table")), &t));
        assert_eq!(titles(&pinned), ["Run 1", "Run 2", "Run 3"]);
        assert!(pinned.runs()[2].displayed.sets[0].is_error);
        assert!(!pinned.runs()[1].displayed.sets[0].is_error);
        assert_eq!(pinned.runs()[2].sql, "select * from nope");
    }

    /// An execution that was replaced by a newer one is dropped.
    #[test]
    fn stale_execution_result_is_dropped() {
        let mut results = QueryResults::new(false);
        let first = results.begin("select 1", false, None);
        let second = results.begin("select 2", false, None);
        assert!(!results.finish(&first, Outcome::Results(vec![data(1)]), &t));
        assert!(results.is_executing());
        assert!(results.displayed().is_none());
        assert!(results.finish(&second, Outcome::Results(vec![data(2)]), &t));
        assert_eq!(first_cell(results.displayed().unwrap()), json!(2));
        // A ticket cannot be reused after its execution ended.
        assert!(!results.finish(&second, Outcome::Results(vec![data(3)]), &t));
        assert_eq!(first_cell(results.displayed().unwrap()), json!(2));
    }

    /// `QS:6834-6838`: a cancelled execution that kept a run restores it and drops the answer.
    #[test]
    fn cancelled_with_retained_run_restores_it() {
        let mut results = QueryResults::new(false);
        results.toggle_auto_keep();
        run(&mut results, "select 1", false, vec![data(1)]);
        let ticket = results.begin("select 2", false, None);
        assert!(results.is_executing());
        // The kept run stays on screen while the request is pending.
        assert_eq!(first_cell(results.displayed().unwrap()), json!(1));
        assert!(results.cancel_requested(&ticket.execution_id));
        assert!(results.is_cancelling());
        results.cancel_resolved(&ticket.execution_id, CancelOutcome::Acknowledged);
        assert!(!results.finish(&ticket, Outcome::Results(vec![data(99)]), &t));
        assert!(!results.is_executing() && !results.is_cancelling());
        assert_eq!(titles(&results), ["Run 1"]);
        assert_eq!(first_cell(results.displayed().unwrap()), json!(1));
        assert_eq!(results.last_executed_sql(), Some("select 2"));
        assert_eq!(results.base_sql(), Some("select 1"));
    }

    /// Late answers after a cancel (replaces the plan's `cancel_then_late_ok_is_ignored`): Vue shows
    /// a late result when the cancel was acknowledged, and an error the backend reports as the error.
    #[test]
    fn cancel_then_late_ok_is_shown() {
        let mut results = QueryResults::new(false);
        let ticket = results.begin("select 1", false, None);
        assert!(results.cancel_requested(&ticket.execution_id));
        assert!(!results.cancel_requested(&ticket.execution_id), "a second cancel is not allowed");
        results.cancel_resolved(&ticket.execution_id, CancelOutcome::Acknowledged);
        assert!(results.finish(&ticket, Outcome::Results(vec![data(7)]), &t));
        assert_eq!(first_cell(results.displayed().unwrap()), json!(7));
        assert!(!results.is_executing() && !results.is_cancelling());

        let ticket = results.begin("select 2", false, None);
        results.cancel_requested(&ticket.execution_id);
        results.cancel_resolved(&ticket.execution_id, CancelOutcome::Acknowledged);
        assert!(results.finish(&ticket, Outcome::Error(error("canceled")), &t));
        assert!(results.displayed().unwrap().active_set().unwrap().is_error);
    }

    /// `QS:7322-7352`: a declined cancel ends the execution; a failed one shows the error.
    #[test]
    fn declined_and_failed_cancel_end_the_execution() {
        let mut results = QueryResults::new(false);
        let ticket = results.begin("select 1", false, None);
        results.cancel_requested(&ticket.execution_id);
        results.cancel_resolved(&ticket.execution_id, CancelOutcome::Declined);
        assert!(!results.is_executing() && !results.is_cancelling());
        assert!(results.displayed().is_none());
        assert!(!results.finish(&ticket, Outcome::Results(vec![data(1)]), &t), "the late answer is stale now");
        assert!(results.displayed().is_none());

        let ticket = results.begin("select 1", false, None);
        results.cancel_requested(&ticket.execution_id);
        results.cancel_resolved(&ticket.execution_id, CancelOutcome::Failed(error("cancel failed")));
        assert!(!results.is_executing());
        let set = results.displayed().unwrap().active_set().unwrap();
        assert!(set.is_error && set.error_text() == "cancel failed");
        assert!(!results.finish(&ticket, Outcome::Results(vec![data(1)]), &t));
    }

    /// `clearAcknowledgedCancelIfStillRunning` (`QS:4658`): no answer after an acknowledged cancel.
    #[test]
    fn settle_cancel_shows_query_canceled_or_restores() {
        let mut results = QueryResults::new(false);
        let ticket = results.begin("select 1", false, None);
        results.settle_cancel(&ticket.execution_id, &t);
        assert!(results.is_executing(), "settling only applies after a cancel was requested");
        results.cancel_requested(&ticket.execution_id);
        results.settle_cancel(&ticket.execution_id, &t);
        assert!(!results.is_executing());
        assert_eq!(results.displayed().unwrap().active_set().unwrap().error_text(), "Query canceled");

        let mut kept = QueryResults::new(true);
        run(&mut kept, "select 1", false, vec![data(1)]);
        let ticket = kept.begin("select 2", false, None);
        kept.cancel_requested(&ticket.execution_id);
        kept.settle_cancel(&ticket.execution_id, &t);
        assert_eq!(first_cell(kept.displayed().unwrap()), json!(1));
        assert_eq!(titles(&kept), ["Run 1"]);
    }

    /// `QS:1783-1795`
    #[test]
    fn close_result_removes_active_run_else_clears_displayed() {
        let mut results = QueryResults::new(false);
        assert!(!results.close_result());
        run(&mut results, "select 1", false, vec![data(1)]);
        assert!(results.can_close_result());
        assert!(results.close_result());
        assert!(results.displayed().is_none());
        assert_eq!(results.base_sql(), Some("select 1"), "clearResultPayload keeps resultBaseSql");
        assert!(!results.can_close_result());

        run(&mut results, "select 2", false, vec![data(2)]);
        run(&mut results, "select 3", true, vec![data(3)]);
        assert!(!results.can_close_result(), "with an active run the close button is hidden");
        assert!(results.close_result(), "but the store closes the active run");
        assert_eq!(titles(&results), ["Run 1"]);
        assert_eq!(first_cell(results.displayed().unwrap()), json!(2));
        assert_eq!(results.base_sql(), Some("select 2"));
    }

    /// `QS:1797-1820`
    #[test]
    fn clear_returns_false_when_nothing_or_executing() {
        let mut results = QueryResults::new(false);
        assert!(!results.clear());
        run(&mut results, "select 1", false, vec![data(1)]);
        run(&mut results, "select 2", true, vec![data(2)]);
        let ticket = results.begin("select 3", false, None);
        assert!(!results.clear(), "executing");
        results.finish(&ticket, Outcome::Results(vec![data(3)]), &t);
        assert!(results.clear());
        assert!(results.runs().is_empty() && results.displayed().is_none() && results.active_run().is_none());
        assert!(!results.clear());
        // The next run starts again at Run 1 (`nextResultRunSequence`).
        run(&mut results, "select 4", true, vec![data(4)]);
        run(&mut results, "select 5", true, vec![data(5)]);
        assert_eq!(titles(&results), ["Run 1", "Run 2"]);
    }

    /// `CA:1066-1100` and `QS:1691-1760`
    #[test]
    fn run_menu_ops() {
        let mut results = QueryResults::new(true);
        for n in 1..=4 {
            run(&mut results, &format!("select {n}"), false, vec![data(n)]);
        }
        let ids: Vec<u64> = results.runs().iter().map(|run| run.id).collect();
        assert!(!results.can_unpin_all());
        results.toggle_run_pinned(ids[1]);
        results.toggle_run_pinned(ids[2]);
        assert!(results.can_unpin_all());
        assert_eq!(results.unpin_all(), 2);
        assert!(!results.can_unpin_all());
        assert_eq!(results.unpin_all(), 0);
        assert_eq!(results.toggle_run_pinned(9999), None);

        assert!(results.can_close_other_runs());
        assert!(!results.can_close_runs_left(ids[0]) && results.can_close_runs_left(ids[1]));
        assert!(results.can_close_runs_right(ids[2]) && !results.can_close_runs_right(ids[3]));

        // Close right of Run 3: Run 3 becomes active, Run 4 goes.
        assert!(results.close_runs_right(ids[2]));
        assert_eq!(titles(&results), ["Run 1", "Run 2", "Run 3"]);
        assert_eq!(results.active_run(), Some(ids[2]));
        assert_eq!(results.base_sql(), Some("select 3"));
        assert!(!results.close_runs_right(ids[2]));
        // Close left of Run 2.
        assert!(results.close_runs_left(ids[1]));
        assert_eq!(titles(&results), ["Run 2", "Run 3"]);
        assert_eq!(results.active_run(), Some(ids[1]));
        assert!(!results.close_runs_left(ids[1]));
        // Close others.
        assert!(results.close_other_runs(ids[1]));
        assert_eq!(titles(&results), ["Run 2"]);
        assert!(!results.can_close_other_runs());
        assert!(!results.close_other_runs(ids[1]));
        // Removing the last run clears the display but keeps the base SQL.
        assert!(results.remove_run(ids[1]));
        assert!(results.displayed().is_none() && results.active_run().is_none());
        assert_eq!(results.base_sql(), Some("select 2"));
        assert!(!results.remove_run(ids[1]));
    }

    #[test]
    fn removing_the_active_run_activates_its_neighbour() {
        let mut results = QueryResults::new(true);
        for n in 1..=3 {
            run(&mut results, &format!("select {n}"), false, vec![data(n)]);
        }
        let ids: Vec<u64> = results.runs().iter().map(|run| run.id).collect();
        assert!(results.select_run(ids[1]));
        assert!(results.remove_run(ids[1]));
        assert_eq!(results.active_run(), Some(ids[2]), "the run that took its place");
        assert!(results.remove_run(ids[2]));
        assert_eq!(results.active_run(), Some(ids[0]));
        // Removing an inactive run leaves the active one.
        run(&mut results, "select 4", false, vec![data(4)]);
        let active = results.active_run();
        assert!(results.remove_run(ids[0]));
        assert_eq!(results.active_run(), active);
    }

    /// `QS:2601-2603` and `:6660-6690`
    #[test]
    fn multi_statement_sets_and_active_index() {
        let mut results = QueryResults::new(false);
        run(&mut results, "a; b; c", false, vec![statement(Some(1), 0), statement(None, 1), statement(Some(2), 2)]);
        let displayed = results.displayed().unwrap();
        assert_eq!(displayed.sets.len(), 3);
        assert_eq!(displayed.active_result_index(), Some(0));
        let items = results.tabular_items();
        assert_eq!(items.iter().map(|item| (item.index, item.n)).collect::<Vec<_>>(), [(0, 1), (2, 2)]);

        // An error result becomes active (`QS:6677-6680`).
        let mut failing = statement(Some(1), 1);
        failing.is_error = true;
        run(&mut results, "a; b; c", false, vec![statement(Some(1), 0), failing, statement(Some(3), 2)]);
        assert_eq!(results.displayed().unwrap().active, 1);

        // With no data result the first stays active.
        run(&mut results, "u; d", false, vec![statement(None, 0), statement(None, 1)]);
        assert_eq!(results.displayed().unwrap().active, 0);

        // `setActiveResultIndex` ignores out-of-range indexes and single results.
        run(&mut results, "a; b", false, vec![statement(Some(1), 0), statement(Some(2), 1)]);
        assert!(results.select_result(1));
        assert_eq!(results.displayed().unwrap().active, 1);
        assert!(!results.select_result(5));
        run(&mut results, "one", false, vec![data(1)]);
        assert_eq!(results.displayed().unwrap().active_result_index(), None);
        assert!(!results.select_result(0));
    }

    /// `focusSqlServerDataResult` (`useSqlExecution.ts:360-368`)
    #[test]
    fn sqlserver_message_result_focuses_data() {
        let mut message = statement(None, 0);
        message.server_message = true;
        let mut results = QueryResults::new(false);
        run(&mut results, "print; select", false, vec![message.clone(), statement(Some(1), 1)]);
        // The generic pick is the first result with columns, so force the pseudo-result active.
        results.select_result(0);
        assert!(results.focus_sqlserver_data_result());
        assert_eq!(results.displayed().unwrap().active, 1);
        assert!(!results.focus_sqlserver_data_result(), "already on data");

        let mut only_messages = QueryResults::new(false);
        let mut second = statement(None, 1);
        second.server_message = true;
        run(&mut only_messages, "print; print", false, vec![message, second]);
        only_messages.focus_sqlserver_data_result();
        assert_eq!(only_messages.displayed().unwrap().active, 0, "no data result: the message stays focused");

        let mut plain = QueryResults::new(false);
        run(&mut plain, "select", false, vec![data(1)]);
        assert!(!plain.focus_sqlserver_data_result());
    }

    fn batch(count: usize, continue_on_error: bool) -> BatchExecution {
        BatchExecution {
            execution_id: String::new(),
            total: count,
            completed: 0,
            continue_on_error,
            items: (0..count)
                .map(|index| {
                    BatchItem::new(
                        index,
                        &format!("select {index}"),
                        index * 10,
                        index * 10 + 8,
                        if index == 0 { BatchStatus::Running } else { BatchStatus::Pending },
                    )
                })
                .collect(),
        }
    }

    fn progress(
        ticket: &ExecutionTicket,
        statement_index: usize,
        completed: usize,
        total: usize,
        success: bool,
    ) -> QueryBatchProgress {
        QueryBatchProgress {
            execution_id: ticket.execution_id.clone(),
            statement_index,
            completed,
            total,
            success,
            execution_time_ms: 5,
            affected_rows: 2,
            error: None,
        }
    }

    fn statuses(results: &QueryResults) -> Vec<BatchStatus> {
        results.batch().unwrap().items.iter().map(|item| item.status).collect()
    }

    /// `applyBatchSqlProgress`, `reconcileBatchSqlResults`, `finishBatchSqlExecution` (`QS:~400-460`).
    #[test]
    fn batch_progress_updates_items() {
        use BatchStatus::*;
        let mut results = QueryResults::new(false);
        let ticket = results.begin("a; b; c; d", false, Some(batch(4, false)));
        assert_eq!(statuses(&results), [Running, Pending, Pending, Pending]);
        results.progress(&ticket, &progress(&ticket, 0, 1, 4, true), &t);
        assert_eq!(statuses(&results), [Success, Running, Pending, Pending]);
        assert_eq!(results.batch().unwrap().completed, 1);
        assert_eq!(results.batch().unwrap().items[0].execution_time_ms, Some(5));
        // A progress event for another execution is ignored.
        let mut foreign = progress(&ticket, 1, 2, 4, true);
        foreign.execution_id = "other".into();
        results.progress(&ticket, &foreign, &t);
        assert_eq!(statuses(&results), [Success, Running, Pending, Pending]);
        // A skipped-ahead event completes the statements before it.
        results.progress(&ticket, &progress(&ticket, 2, 3, 4, true), &t);
        assert_eq!(statuses(&results), [Success, Success, Success, Running]);
        // The summary shows the live batch while executing.
        assert_eq!(results.summary_items().len(), 4);

        let sets = (0..3).map(|index| statement(Some(index as i64), index)).collect();
        assert!(results.finish(&ticket, Outcome::Results(sets), &t));
        // Statement 3 never reported: `finishBatchSqlExecution` skips it.
        assert_eq!(statuses(&results), [Success, Success, Success, Skipped]);
        assert_eq!(results.batch().unwrap().completed, 3);
        assert_eq!(
            results.displayed().unwrap().batch.as_ref().unwrap().items.len(),
            4,
            "the displayed result keeps the batch"
        );
        assert!(!results.is_executing());
    }

    #[test]
    fn failed_progress_stops_the_batch_unless_continuing() {
        use BatchStatus::*;
        let mut stop = QueryResults::new(false);
        let ticket = stop.begin("a; b; c", false, Some(batch(3, false)));
        stop.progress(&ticket, &progress(&ticket, 0, 1, 3, false), &t);
        assert_eq!(statuses(&stop), [Error, Pending, Pending]);
        stop.finish(&ticket, Outcome::Results(vec![statement(Some(1), 0)]), &t);
        assert_eq!(statuses(&stop), [Success, Skipped, Skipped], "the final results reconcile the statuses");

        let mut go_on = QueryResults::new(false);
        let ticket = go_on.begin("a; b; c", false, Some(batch(3, true)));
        go_on.progress(&ticket, &progress(&ticket, 0, 1, 3, false), &t);
        assert_eq!(statuses(&go_on), [Error, Running, Pending]);
    }

    /// `failBatchSqlExecution` + `finishBatchSqlExecution(cancelled)`
    #[test]
    fn cancelled_batch_marks_the_running_statement() {
        use BatchStatus::*;
        let mut results = QueryResults::new(false);
        let ticket = results.begin("a; b; c", false, Some(batch(3, false)));
        results.progress(&ticket, &progress(&ticket, 0, 1, 3, true), &t);
        results.cancel_requested(&ticket.execution_id);
        results.finish(&ticket, Outcome::Error(error("Query canceled")), &t);
        assert_eq!(statuses(&results), [Success, Cancelled, Skipped]);
    }

    /// Foundation property: closing a result frees it.
    #[test]
    fn closing_drops_every_arc() {
        let mut results = QueryResults::new(true);
        let mut weak: Vec<Weak<CompactResult>> = Vec::new();
        for n in 1..=3 {
            let set = data(n);
            weak.push(Arc::downgrade(&set.result));
            run(&mut results, &format!("select {n}"), false, vec![set]);
        }
        let multi = vec![statement(Some(1), 0), statement(Some(2), 1)];
        weak.extend(multi.iter().map(|set| Arc::downgrade(&set.result)));
        run(&mut results, "a; b", false, multi);
        assert!(weak.iter().all(|w| w.upgrade().is_some()));
        assert!(results.clear());
        assert!(weak.iter().all(|w| w.upgrade().is_none()), "clear must drop every result");

        // A plain re-run frees the previous result as soon as the next one starts.
        let mut plain = QueryResults::new(false);
        let set = data(1);
        let first = Arc::downgrade(&set.result);
        run(&mut plain, "select 1", false, vec![set]);
        let _ticket = plain.begin("select 2", false, None);
        assert!(first.upgrade().is_none());
    }

    /// The executor's compact result is adopted as it is, not copied or converted again.
    #[test]
    fn from_shared_keeps_the_arc() {
        let shared = Arc::new(CompactResult::from(
            serde_json::from_value::<QueryResult>(
                json!({ "columns": ["x"], "rows": [[1], [null]], "affected_rows": 0, "execution_time_ms": 1 }),
            )
            .unwrap(),
        ));
        let set = ResultSet::from_shared(shared.clone());
        assert!(Arc::ptr_eq(&set.result, &shared));
        assert_eq!(set.result.rows.len(), 2);
        assert!(!set.is_error && set.error.is_none());
    }

    /// Replacing or clearing a result above the release threshold drops it like any other (the page
    /// release runs on a worker, `CompactRows::drop`); this only checks that the drop completes and
    /// frees the Arc.
    #[test]
    fn dropping_a_big_result_frees_it() {
        let cell = "x".repeat(200);
        let row = vec![Value::String(cell); 10];
        let rows = vec![row; 5_000]; // 5,000 x 10 x ~203 B encoded: over 8 MiB
        let mut value = json!({ "columns": ["x"], "rows": [], "affected_rows": 0, "execution_time_ms": 1 });
        value["rows"] = Value::Array(rows.into_iter().map(Value::Array).collect());
        let set = ResultSet::new(serde_json::from_value(value).unwrap());
        assert!(set.result.rows.heap_bytes() > crate::memory::RELEASE_THRESHOLD_BYTES);
        let mut results = QueryResults::new(false);
        let weak = Arc::downgrade(&set.result);
        run(&mut results, "select 1", false, vec![set]);
        assert!(results.clear());
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn has_query_output_follows_vue() {
        let mut results = QueryResults::new(false);
        assert!(!results.has_query_output());
        let ticket = results.begin("select 1", false, None);
        assert!(results.has_query_output(), "executing counts");
        results.finish(&ticket, Outcome::Results(vec![data(1)]), &t);
        assert!(results.has_query_output());
        results.close_result();
        assert!(!results.has_query_output());
    }

    #[test]
    fn default_view_is_messages_only_for_message_only_results() {
        let view = |value: Value| {
            let result: QueryResult = serde_json::from_value(value).unwrap();
            default_view_for_result(&CompactResult::from(result))
        };
        let message = json!([{ "severity": "notice", "message": "hi" }]);
        assert_eq!(
            view(json!({ "columns": [], "rows": [], "affected_rows": 0, "execution_time_ms": 1, "messages": message })),
            OutputView::Messages
        );
        assert_eq!(
            view(json!({ "columns": [], "rows": [], "affected_rows": 1, "execution_time_ms": 1, "messages": message })),
            OutputView::Summary
        );
        assert_eq!(
            view(
                json!({ "columns": ["a"], "rows": [], "affected_rows": 0, "execution_time_ms": 1, "messages": message })
            ),
            OutputView::Summary
        );
        assert_eq!(
            view(json!({ "columns": [], "rows": [], "affected_rows": 0, "execution_time_ms": 1 })),
            OutputView::Summary
        );
    }

    /// FB8: a 100,000-row result is held as bytes, not as 100,000 `Vec<Value>`, and is shared by
    /// `Arc` between the model, the summary and any copy of the set.
    #[test]
    fn result_set_keeps_compact_rows_shared_by_arc() {
        let row = |i: usize| vec![json!(i), json!(format!("name {i}")), Value::Null, json!("2026-06-11")];
        let rows: Vec<Vec<Value>> = (0..100_000).map(row).collect();
        let result: QueryResult = serde_json::from_value(json!({
            "columns": ["id", "name", "n", "d"], "rows": rows, "affected_rows": 0, "execution_time_ms": 1,
        }))
        .unwrap();
        // What the same rows cost as `Vec<Vec<Value>>`: the inline cells alone, strings excluded.
        let value_cells = result.rows.len() * 4 * size_of::<Value>();

        let set = ResultSet::new(result);
        assert_eq!(set.result.rows.len(), 100_000);
        assert_eq!(set.result.rows.value(99_999, 1), Some(json!("name 99999")));
        assert!(
            set.result.rows.heap_bytes() < value_cells / 3,
            "{} B compact vs {value_cells} B of inline Value cells",
            set.result.rows.heap_bytes()
        );

        let copy = set.clone();
        assert!(Arc::ptr_eq(&copy.result, &set.result), "cloning a set shares its rows");
        let items = summary_items_of(std::slice::from_ref(&set), None);
        assert!(Arc::ptr_eq(items[0].result.as_ref().unwrap(), &set.result), "the summary shares them too");
    }

    #[test]
    fn error_text_reads_the_first_cell() {
        assert_eq!(ResultSet::error_result("boom", None).error_text(), "boom");
        let empty: QueryResult =
            serde_json::from_value(json!({ "columns": ["a"], "rows": [], "affected_rows": 0, "execution_time_ms": 0 }))
                .unwrap();
        assert_eq!(ResultSet::new(empty).error_text(), "");
        let null_cell: QueryResult = serde_json::from_value(
            json!({ "columns": ["a"], "rows": [[null]], "affected_rows": 0, "execution_time_ms": 0 }),
        )
        .unwrap();
        assert_eq!(ResultSet::new(null_cell).error_text(), "");
    }

    /// A grid Refresh (`onReloadData`, `useDataGridActions.ts:317-332`) keeps the displayed result
    /// on screen while it runs (`preserveResultDuringExecution`), keeps the group's active set
    /// (`preserveActiveResultIndex`, `QS:312-315`) and the grid revision (no re-key, `QS:4711`).
    /// A plain run picks the first result with columns again and gets a new revision.
    #[test]
    fn refresh_keeps_result_active_set_and_revision() {
        let mut results = QueryResults::new(false);
        run(&mut results, "a; b; c", false, vec![statement(Some(1), 0), statement(Some(2), 1), statement(Some(3), 2)]);
        assert!(results.select_result(2));
        let revision = results.displayed().unwrap().revision;

        let ticket = results.begin_refresh("a; b; c", None);
        let shown = results.displayed().expect("the result stays on screen while the refresh runs");
        assert_eq!(shown.active, 2);
        assert!(results.finish(
            &ticket,
            Outcome::Results(vec![statement(Some(4), 0), statement(Some(5), 1), statement(Some(6), 2)]),
            &t
        ));
        let displayed = results.displayed().unwrap();
        assert_eq!(displayed.active, 2, "preserveActiveResultIndex");
        assert_eq!(first_cell(displayed), json!(6));
        assert_eq!(displayed.revision, revision, "the grid is not re-keyed");

        // An error set still wins (`QS:6679`).
        let ticket = results.begin_refresh("a; b; c", None);
        assert!(results.finish(&ticket, Outcome::Results(vec![statement(Some(4), 0), error("boom")]), &t));
        assert_eq!(results.displayed().unwrap().active, 1);

        // A plain run is a new result: first tabular set, new revision.
        assert!(results.select_result(0));
        let revision = results.displayed().unwrap().revision;
        let ticket = results.begin("a; b; c", false, None);
        assert!(results.displayed().is_none(), "a plain run clears the display");
        assert!(results.finish(
            &ticket,
            Outcome::Results(vec![statement(None, 0), statement(Some(5), 1), statement(Some(6), 2)]),
            &t
        ));
        let displayed = results.displayed().unwrap();
        assert_eq!(displayed.active, 1);
        assert_ne!(displayed.revision, revision);
    }

    // ---- result runtime cache (P2.7 Task 7) ----

    fn kept_runs(count: i64) -> QueryResults {
        let mut results = QueryResults::new(true);
        for n in 1..=count {
            run(&mut results, &format!("select {n}"), false, vec![data(n)]);
        }
        results
    }

    /// `QS:1882-1886`: a run is dropped only while it is inactive with the payload that was written.
    #[test]
    fn run_eviction_needs_an_inactive_unchanged_run() {
        let mut results = kept_runs(3);
        let ids: Vec<u64> = results.runs().iter().map(|run| run.id).collect();
        let inactive: Vec<u64> = results.inactive_run_payloads().iter().map(|run| run.id).collect();
        assert_eq!(inactive, ids[..2]);
        let identity = results.runs()[0].displayed.identity();
        let dropped = results.mark_run_evicted(ids[0], "k0".into(), &identity).expect("evicted");
        assert_eq!(first_cell(&dropped), json!(1));
        let evicted = &results.runs()[0];
        assert!(!evicted.loaded && evicted.cache.evicted);
        assert_eq!(evicted.cache.state, Some(ResultCacheState::Disk));
        assert_eq!(evicted.cache.key.as_deref(), Some("k0"));
        assert!(evicted.displayed.sets.is_empty(), "the rows left the model");

        // The run became active while its write was in flight: kept.
        let identity = results.runs()[1].displayed.identity();
        assert!(results.select_run(ids[1]));
        assert!(results.mark_run_evicted(ids[1], "k1".into(), &identity).is_none());
        // Another payload than the one written: kept.
        let other = PayloadIdentity { revision: 0, results: Vec::new() };
        assert!(results.mark_run_evicted(ids[2], "k2".into(), &other).is_none());
        assert!(results.runs()[2].loaded);
        // The active run is never evicted.
        let active = results.active_run().unwrap();
        let identity = results.displayed().unwrap().identity();
        assert!(results.mark_run_evicted(active, "k".into(), &identity).is_none());
    }

    /// Selecting an evicted run asks for its payload; restoring puts it back as `Memory`.
    #[test]
    fn evicted_run_is_read_back_on_selection() {
        let mut results = kept_runs(2);
        let first = results.runs()[0].id;
        let identity = results.runs()[0].displayed.identity();
        let payload = results.mark_run_evicted(first, "k".into(), &identity).unwrap();
        assert!(results.select_run(first));
        assert!(results.displayed().is_none(), "nothing to show until it is read");
        assert_eq!(results.take_active_load_request(), Some(first));
        assert_eq!(results.take_active_load_request(), None);
        assert!(results.restore_run_payload(first, payload));
        assert_eq!(first_cell(results.displayed().unwrap()), json!(1));
        assert_eq!(results.runs()[0].cache.state, Some(ResultCacheState::Memory));
        assert!(!results.restore_run_payload(first, Displayed::from_sets(vec![data(5)], "x")), "already loaded");
    }

    /// `evictCachedResult` / `reloadEvictedTab`: the evicted result counts as output, can be closed, comes
    /// back once, and a new run deletes its row.
    #[test]
    fn evicted_displayed_result_round_trip() {
        let mut results = QueryResults::new(false);
        run(&mut results, "select 1", false, vec![data(1)]);
        let identity = results.displayed().unwrap().identity();
        let payload = results.evict_displayed("tab:t:result".into(), &identity).expect("evicted");
        assert!(results.displayed().is_none());
        assert!(results.has_query_output() && results.can_close_result());
        assert_eq!(results.persisted().cache_key.as_deref(), Some("tab:t:result"));
        assert!(results.persisted().evicted);
        assert!(results.restore_displayed(payload.clone()));
        assert!(!results.restore_displayed(payload), "a second read is dropped");
        assert_eq!(first_cell(results.displayed().unwrap()), json!(1));
        assert!(!results.persisted().evicted);
        assert_eq!(results.persisted().cache_key, None);
        // A new run replaces it: its row is deleted.
        run(&mut results, "select 2", false, vec![data(2)]);
        assert_eq!(results.take_pending_deletes(), ["tab:t:result"]);
        assert_eq!(results.tab_cache(), &CacheMeta::default());
    }

    /// A missing row leaves the missing state; the re-execution clears the evicted flag.
    #[test]
    fn missing_evicted_result() {
        let mut results = QueryResults::new(false);
        run(&mut results, "select 1", false, vec![data(1)]);
        let identity = results.displayed().unwrap().identity();
        results.evict_displayed("k".into(), &identity).unwrap();
        results.mark_displayed_missing();
        assert_eq!(results.tab_cache().state, Some(ResultCacheState::Missing));
        results.clear_evicted();
        assert!(!results.tab_cache().evicted);
        // An execution in flight refuses the eviction.
        run(&mut results, "select 1", false, vec![data(1)]);
        let identity = results.displayed().unwrap().identity();
        let _ticket = results.begin("select 2", false, None);
        assert!(results.evict_displayed("k".into(), &identity).is_none());
    }

    /// The typed open-tabs fields round-trip through a restore: runs without payload (state `Disk` with a
    /// key), the active run, auto-keep and the evicted result.
    #[test]
    fn persisted_fields_round_trip() {
        let mut results = kept_runs(2);
        let first = results.runs()[0].id;
        let identity = results.runs()[0].displayed.identity();
        results.mark_run_evicted(first, "tab:t:run:a".into(), &identity).unwrap();
        results.mark_run_persisted(results.runs()[1].id, "tab:t:run:b".into());
        let saved = results.persisted();
        assert_eq!(saved.runs.len(), 2);
        assert!(saved.runs[0].result_evicted && !saved.runs[1].result_evicted);
        assert_eq!(saved.auto_save, Some(true));
        assert_eq!(saved.active_run_id.as_deref(), Some(results.runs()[1].uid.as_str()));

        let mut restored = QueryResults::new(false);
        restored.restore_persisted(&saved);
        assert_eq!(restored.persisted(), saved);
        assert!(restored.auto_keep());
        assert!(restored.runs().iter().all(|run| !run.loaded));
        assert_eq!(restored.runs()[1].cache.state, Some(ResultCacheState::Disk));
        assert!(restored.displayed().is_none() && restored.has_query_output());
        assert_eq!(restored.active_run(), Some(restored.runs()[1].id));
    }

    /// Removing a run and clearing queue their rows for deletion; closing the tab hands every payload back.
    #[test]
    fn removed_and_cleared_rows_are_queued() {
        let mut results = kept_runs(3);
        let ids: Vec<u64> = results.runs().iter().map(|run| run.id).collect();
        for (index, id) in ids.iter().enumerate() {
            results.mark_run_persisted(*id, format!("k{index}"));
        }
        assert!(results.remove_run(ids[0]));
        assert_eq!(results.take_pending_deletes(), ["k0"]);
        assert!(results.clear());
        assert_eq!(results.take_pending_deletes(), ["k1", "k2"]);

        let mut results = kept_runs(2);
        results.current = None;
        let payloads = results.take_all_payloads();
        assert_eq!(payloads.len(), 2);
        assert!(results.runs().is_empty() && !results.has_query_output());
    }
}
