//! `QuerySurface`: editor toolbar, SQL editor on top and the shared result pane below (the query-tab
//! column of `EditorGroup.vue`: `EditorToolbar` + `QueryEditorSurface` over the result pane of
//! `SqlEditorWorkspace.vue`).
//!
//! The surface owns the tab's run flow, the glue between the pieces built separately:
//!
//! - **Resolve** (`tryExecute`, `SE:209-240`): the editor selection or the statement at the cursor
//!   (`rules::resolve_execution`), the required database, then [`guards::check_before_run`].
//! - **Dispatch** (`doExecute`, `SE:370-458`): the output view, `QueryResults::begin` with the batch
//!   of statements, [`Executor::execute`] with its progress events fed to `QueryResults::progress`.
//! - **Apply**: the response becomes [`ResultSet`]s with their sources, goes through
//!   `QueryResults::finish`, then the output view of the result, the history row, the metadata
//!   refresh and the transaction fields of the tab.
//! - **Cancel** (`cancelTabExecution`, `QS:7293`): `Executor::cancel` answers a `CancelOutcome`; a
//!   late result after a successful cancel is shown, as Vue does.
//!
//! Every change to the results goes through `ResultModel::update_results`.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use dbx_app::events::QueryBatchProgress;
use dbx_core::models::connection::ConnectionConfig;
use futures::StreamExt as _;
use gpui_kit::component::v_flex;
use gpui_kit::{
    div, prelude::*, relative, AnyElement, App, AsyncApp, Context, Entity, EventEmitter, Focusable, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, SharedString, Subscription, Task, WeakEntity, Window,
};
use serde_json::Value;

use super::executor::{
    BackendErrorOrString, ExecuteRequest, ExecuteResponse, ExecutedResult, Executor, PagePlan, QueryTarget,
    SourceAnnotations, TxnMode, NON_STREAMING_BATCH_TYPES,
};
use super::guards::{check_before_run, GuardDecision, GuardRequest};
use super::parameter_dialog::{ask_parameters, prepare_execution, ExecutionInput, SubstitutionSettings};
use super::result_pane::{RecoveryAction, ResultModel, ResultPane, ResultPaneEvent};
use super::results::{
    default_view_for_result, BatchExecution, BatchItem, BatchStatus, CancelOutcome, Displayed, ExecutionTicket,
    Outcome, OutputView, PayloadIdentity, QueryResults, ResultRun, ResultSet, RunDisplayMode, SetPage,
};
use super::rules::{self, ExecuteMode, MetadataRefresh, RunFamily};
use super::target::{connection_display_name, database_display_name, tab_title};
use super::target_picker::{TargetPicker, TargetPickerEvent};
use super::toolbar::{looks_like_dml, EditorToolbar, ToolbarEvent, ToolbarState};
use crate::connections::rules::effective_database_type;
use crate::connections::timeout_inheritance::{global_timeouts, inheritance_for};
use crate::core_session::CoreSession;
use crate::editor::behavior::EditorBehavior;
use crate::editor::context_menu::{EditorContextRequest, ObjectAction, ObjectTarget, QueryExportFormat};
use crate::editor::statement_ui::RunStatementRequest;
use crate::editor::{
    ExplainSqlRequest, RunQuery, RunQueryInNewResult, RunSqlShortcutRequest, SchemaCache, SqlEditor, TextChanged,
};
use crate::explain::run::{run_explain, CoreExplainBackend, ExplainBackend, ExplainRequest, ExplainSink};
use crate::explain::state::{explain_mode, toggle_explain_mode, ExplainState};
use crate::explain::viewer::ExplainViewer;
use crate::grid::{CompactResult, CountProvider};
use crate::i18n::backend_errors::{
    translate_any_backend_error, translate_backend_error, translate_structured_backend_error,
};
use crate::i18n::{t, t_args, I18n};
use crate::redis::shield::shield_on;
use crate::settings::editor::EditorSettingsView;
use crate::settings::keys::SHARED_RESULTS_PANE_SIZE;
use crate::settings::SettingsStore;
use crate::tabs::persist::PersistedResults;
use crate::tabs::result_cache::{cache_key, run_cache_key, ResultSnapshot, SnapshotDisplayed, SnapshotRun};
use crate::tabs::result_cache_service::ResultCacheService;
use crate::theme::{self, DbxTheme};
use crate::widgets::splitter::{SplitAxis, Splitter};
use crate::workspace::query_tabs::effective_type;
use crate::workspace::title_bar::Toast;
use dbx_core::models::connection::DatabaseType;

/// Result pane share of the editor+result area: `SqlEditorWorkspace.vue` shared
/// result pane default (`SHARED_RESULT_PANE_DEFAULT_SIZE`, 32%).
pub const RESULTS_PANE_PERCENT: f32 = 32.0;
/// `SHARED_RESULT_PANE_MIN_SIZE` / `SHARED_RESULT_PANE_MAX_SIZE`: the divider keeps the result pane
/// between 12 % and 80 % (the editor pane keeps at least `100 - 80`).
pub const RESULTS_PANE_MIN_PERCENT: f32 = 12.0;
pub const RESULTS_PANE_MAX_PERCENT: f32 = 80.0;
/// `CANCEL_ACK_SETTLE_TIMEOUT_MS` (`queryStore.ts:118`): how long an acknowledged cancel waits for the
/// execution's own answer before the tab leaves the executing state.
pub const CANCEL_ACK_SETTLE: Duration = Duration::from_millis(2_000);
/// The toast of a run with no statement at the cursor.
pub const NO_STATEMENT_TOAST: Duration = Duration::from_millis(3_000);
/// The toast of a page that failed to load.
pub const PAGE_ERROR_TOAST: Duration = Duration::from_millis(4_000);
/// `toast(t("explain.emptySql"))` takes the `useToast` default (`SE:663`, `:690`).
pub const EXPLAIN_EMPTY_TOAST: Duration = Duration::from_millis(2_000);
/// A refusal or the final `explainError` (`SE:673`, `:679`).
pub const EXPLAIN_ERROR_TOAST: Duration = Duration::from_millis(5_000);

/// `!executableSql.trim()` (`EditorToolbar.vue:401,427`, `ContentArea.vue:1344`): the toolbar and
/// Mod+E gate on the trimmed selection, else the document, so comment-only text still counts.
fn editor_sql_blank(text: &str) -> bool {
    rules::js_trim(text).is_empty()
}

/// The editor behavior for the current `EditorSettings` (defaults when the
/// global is not installed, e.g. in unit tests).
fn editor_behavior(cx: &gpui_kit::App) -> EditorBehavior {
    cx.try_global::<EditorSettingsView>().map_or_else(EditorBehavior::defaults, EditorBehavior::from_settings)
}

/// The applied editor settings (the defaults without the global).
fn editor_settings(cx: &App) -> EditorSettingsView {
    cx.try_global::<EditorSettingsView>().cloned().unwrap_or_else(EditorSettingsView::defaults)
}

/// A [`crate::i18n::Translate`] over a clone of the I18n table, usable while entities are borrowed.
fn translator(i18n: Option<I18n>) -> impl Fn(&str, &[(&str, &str)]) -> String {
    move |key, args| match &i18n {
        Some(i18n) => i18n.translate(key, args),
        None => key.to_string(),
    }
}

/// What a query tab asks of the workspace that it cannot do alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuerySurfaceEvent {
    /// A toolbar request the workspace handles: `ChangeConnection`, `SetDefaultDatabase` and
    /// `ClearDefaultDatabase`.
    Toolbar(ToolbarEvent),
    /// A run changed the schema: the sidebar reloads the node (`sqlMetadataRefreshTarget`).
    MetadataChanged(MetadataRefresh, QueryTarget),
    /// The tab started or stopped executing, or started cancelling (the P2.7 tab spinner follows it).
    ExecutionStateChanged,
    /// "Change connection / query timeout" of the error state: open the connection on its Advanced tab.
    ChangeTimeout { connection_id: String },
    /// The editor text changed (`updateSql`): the tab store mirrors `sql` (P2.7, the dirty marker).
    SqlChanged,
    /// The text was saved (`markTabClean`): the tab store sets `originalSql = sql`.
    MarkedClean,
    /// An object action of the editor context menu (`emitContextObjectAction`, `QE:1888-1906`):
    /// View data opens the table's data tab (P2.6); the structure and DDL actions are P3.
    ObjectAction { action: ObjectAction, target: ObjectTarget },
}

/// The tab fields the toolbar shows (`tab.isExecuting`, `tab.autoCommit`, `tab.txnSessionId` ...).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabRunState {
    pub executing: bool,
    pub cancelling: bool,
    /// `tab.autoCommit !== false`.
    pub auto_commit: bool,
    /// `tab.txnSessionId`.
    pub txn_session: Option<String>,
    pub txn_auto_rolled_back: bool,
    /// `tab.isExplaining`: the mirror of `ExplainState.explaining` (R14), kept by
    /// [`QuerySurface::update_explain`].
    pub explaining: bool,
}

impl Default for TabRunState {
    fn default() -> Self {
        Self {
            executing: false,
            cancelling: false,
            auto_commit: true,
            txn_session: None,
            txn_auto_rolled_back: false,
            explaining: false,
        }
    }
}

/// `SqlExecutionOptions` plus the pagination override of `executeTabSql`.
#[derive(Clone, Debug, Default)]
pub struct RunOptions {
    /// `openInNewResultTab` (`Mod+\`): keep the displayed result as a run and add a new one.
    pub open_in_new_result: bool,
    /// `options.pagination` as `(limit, offset)`: the page size of the first page. The offset must
    /// be 0 (continuation pages are P2.5); `None` uses the `pageSize` setting.
    pub pagination: Option<(usize, usize)>,
    /// `options.resultBaseSql`: the base SQL the result is published under when it differs from
    /// the SQL sent (a database sort sends the sorted wrapper).
    pub result_base_sql: Option<String>,
    /// Editor byte offset of the SQL, for the sources of its results (`sourceOffset`).
    pub source_offset: Option<usize>,
    /// The grid's Refresh: `onReloadData` calls `executeTabSql` directly
    /// (`useDataGridActions.ts:317-364`), so the output view and history of `useSqlExecution`
    /// are skipped and the displayed result stays until the answer replaces it in place.
    pub refresh: bool,
    /// `batchResume` (`queryStore.resumeBatchSql`, P2.8 Task 8): the rest of a failed batch.
    pub resume: Option<BatchResume>,
    /// `continueOnErrorOnBatch` for this run only (a resume's skip-all).
    pub continue_on_error: Option<bool>,
}

/// `executeTabSql`'s `batchResume` option.
#[derive(Clone, Debug)]
pub struct BatchResume {
    /// The prepared batch (`prepareBatchSqlRecovery`).
    pub batch: BatchExecution,
    /// The sets shown before the resume (`previousResults`).
    pub previous: Vec<ResultSet>,
    /// `startStatementIndex`.
    pub start: usize,
}

/// The SQL and offset a batch was submitted with (`batch.submittedSql`, `batch.sourceOffset`).
#[derive(Clone, Debug)]
struct BatchSource {
    sql: String,
    source_offset: usize,
}

/// Where the SQL of a user run came from (`SqlExecutionOverride`).
#[derive(Clone, Debug)]
pub enum RunSource {
    /// A string override (a SQL shortcut, Preview changes): `expand(source)`.
    Text(String),
    /// An editor snapshot: the resolved SQL, the selection's first character (a statement range
    /// counts as a selection) and where the declaration context ends (`selectionTo`).
    Snapshot { resolved: String, selection_offset: Option<usize>, declaration_end: usize },
}

/// A page the pager asks for (`emit("paginate", offset, limit)` of `DataGrid.vue`): set `index` of
/// the displayed result, from row `offset`, `limit` rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageRequest {
    pub index: usize,
    pub offset: usize,
    pub limit: usize,
}

/// The execution a tab is waiting for.
#[derive(Clone)]
struct Running {
    ticket: ExecutionTicket,
}

/// Everything `finish_run` needs from the start of a run.
struct RunContext {
    ticket: ExecutionTicket,
    sql: String,
    started: Instant,
    target: QueryTarget,
    connection: Option<ConnectionConfig>,
    /// `effectiveDatabaseTypeForConnection` as the type name (`""` without a connection).
    effective: String,
    statement_count: usize,
    /// [`RunOptions::refresh`].
    refresh: bool,
    /// [`RunOptions::resume`] was set: `executeTabSql` directly (no output view, no history).
    resume: bool,
    /// [`RunOptions::result_base_sql`].
    result_base_sql: Option<String>,
}

/// The database sort of the displayed result (`tab.resultSortColumn` with `resultBaseSql` /
/// `resultSortedSql`): the statement it was sorted from, and the sorted one a Refresh re-runs.
#[derive(Clone, Debug)]
struct DatabaseSort {
    /// The result (`resultGridRevision`) the sort belongs to; a new Run drops it.
    revision: u64,
    base_sql: String,
    sorted_sql: String,
}

/// The settings a run reads (`useSqlExecution` and `executeTabSql`).
struct RunSettings {
    page_size: usize,
    max_rows: Option<usize>,
    global_timeout_secs: u64,
    timeout_inherit: bool,
    continue_on_error: bool,
    multi_view: OutputView,
    execute_mode: ExecuteMode,
    execute_all_on_blank_line: bool,
}

impl RunSettings {
    fn read(connection_id: &str, cx: &App) -> Self {
        let settings = editor_settings(cx);
        let enabled = settings.get("queryResultMaxRowsEnabled") != Some(&Value::Bool(false));
        let max_rows = rules::effective_max_rows(enabled, settings.get("queryResultMaxRows").unwrap_or(&Value::Null));
        Self {
            page_size: settings.result_page_size("pageSize"),
            max_rows,
            global_timeout_secs: global_timeouts(&settings).query_secs,
            timeout_inherit: inheritance_for(connection_id, &settings).query,
            continue_on_error: settings.strict_true("continueOnErrorOnBatch"),
            multi_view: if settings.enum_or_default("multiStatementDefaultView", &["result", "summary"]) == "summary" {
                OutputView::Summary
            } else {
                OutputView::Result
            },
            execute_mode: if settings.execute_mode() == "all" { ExecuteMode::All } else { ExecuteMode::Current },
            execute_all_on_blank_line: settings.execute_all_on_blank_line(),
        }
    }
}

/// `createBatchSqlExecution` (`queryStore.ts:357`): one item per statement, the first running.
/// The options `api.buildSortedQuerySql` gets for a query-result sort (`useDataGridActions.ts:
/// 538-549`).
pub fn sorted_query_options(
    base_sql: &str,
    database_type: Option<dbx_core::models::connection::DatabaseType>,
    result_columns: Vec<String>,
    column_index: usize,
    column: String,
    direction: crate::grid::SortDir,
) -> dbx_core::query_result_sql::SortedQuerySqlOptions {
    use dbx_core::query_result_sql::QuerySortDirection;
    dbx_core::query_result_sql::SortedQuerySqlOptions {
        original_sql: base_sql.to_owned(),
        database_type,
        result_columns,
        column_index,
        column,
        direction: match direction {
            crate::grid::SortDir::Asc => QuerySortDirection::Asc,
            crate::grid::SortDir::Desc => QuerySortDirection::Desc,
        },
    }
}

/// `build_sorted_query_sql` (Tauri `query.rs:441`): the sorted statement, or `None` when the
/// statement cannot be wrapped (`!built.ok || !built.sql`, which Vue toasts as `sortUnsupported`).
pub fn build_sorted_sql(
    base_sql: &str,
    database_type: Option<dbx_core::models::connection::DatabaseType>,
    result_columns: Vec<String>,
    column_index: usize,
    column: String,
    direction: crate::grid::SortDir,
) -> Option<String> {
    let options = sorted_query_options(base_sql, database_type, result_columns, column_index, column, direction);
    let built = dbx_core::query_result_sql::build_sorted_query_sql(options);
    built.ok.then_some(built.sql).flatten().filter(|sql| !sql.is_empty())
}

fn batch_for(
    statements: &[rules::StatementRange],
    effective: &str,
    source_offset: Option<usize>,
    continue_on_error: bool,
) -> Option<BatchExecution> {
    if statements.is_empty() || (statements.len() > 1 && NON_STREAMING_BATCH_TYPES.contains(&effective)) {
        return None;
    }
    let offset = source_offset.unwrap_or(0);
    let items = statements
        .iter()
        .enumerate()
        .map(|(index, statement)| {
            let status = if index == 0 { BatchStatus::Running } else { BatchStatus::Pending };
            BatchItem::new(index, &statement.sql, offset + statement.from, offset + statement.to, status)
        })
        .collect();
    Some(BatchExecution {
        execution_id: String::new(),
        total: statements.len(),
        completed: 0,
        items,
        continue_on_error,
    })
}

/// The result sets of a successful response, with the sources `annotateQueryResultSources` found.
fn result_sets(
    results: Vec<ExecutedResult>,
    sources: &SourceAnnotations,
    plan: &PagePlan,
    exact_total: Option<usize>,
    target: &QueryTarget,
) -> Vec<ResultSet> {
    let count = results.len();
    results
        .into_iter()
        .enumerate()
        .map(|(index, item)| {
            // Already compact: the executor encoded the rows on the runtime.
            let mut set = ResultSet::from_shared(item.result);
            set.is_error = item.execution_error;
            set.error = item.error;
            set.statement_index = item.statement_index;
            set.server_message = item.server_message;
            if let Some(Some(source)) = sources.items.get(index) {
                set.source_statement = Some(source.source_statement.clone());
                set.source_label = source.source_label.clone();
                set.source_from = source.source_from;
                set.source_to = source.source_to;
            }
            set.page = set_page(&set, index, count, plan, exact_total, target);
            set
        })
        .collect()
}

/// The pager state of a freshly run set: its statement was rewritten into a page (a single
/// `SELECT`, or a statement of a batch under `BATCH_PAGINATION_OWNER_OVERRIDE`) and it came back
/// as a table. Anything else has no pager.
fn set_page(
    set: &ResultSet,
    index: usize,
    count: usize,
    plan: &PagePlan,
    exact_total: Option<usize>,
    target: &QueryTarget,
) -> Option<SetPage> {
    if set.is_error || set.server_message || !set.has_columns() {
        return None;
    }
    if !plan.batch.is_empty() {
        let item = plan.batch.get(set.statement_index.unwrap_or(index)).filter(|item| item.paged)?;
        let rows = set.result.rows.len();
        // A page shorter than the page size is the whole statement (`exactTotalFromIncompletePage`).
        let total = rules::exact_total_from_incomplete_page(
            rows,
            set.result.truncated,
            Some(set.result.has_more),
            false,
            Some(item.limit),
            Some(0),
        );
        return Some(SetPage {
            statement: item.statement.clone(),
            target: target.clone(),
            offset: 0,
            limit: item.limit,
            total,
        });
    }
    // An agent cursor pages by session, not by `LIMIT`/`OFFSET`: no pager (parity-gaps).
    if count != 1 || plan.page_sql.is_none() || plan.use_agent_result_session {
        return None;
    }
    let limit = plan.display_page_limit.or(plan.page_limit)?;
    Some(SetPage {
        statement: plan.base_sql.clone(),
        target: target.clone(),
        offset: plan.page_offset.unwrap_or(0),
        limit,
        total: exact_total,
    })
}

/// The text of an error set as the history row stores it (`translateBackendError(t, error, rows[0][0])`).
fn error_set_text(set: &ResultSet, t: crate::i18n::Translate) -> String {
    let raw = set.error_text();
    match &set.error {
        Some(error) => translate_structured_backend_error(t, error, Some(&raw)),
        None => raw,
    }
}

/// `firstQueryExecutionError` over an outcome, translated.
/// `toErrorResult` runs `translateBackendError` on each failed Redis command (`QS:4625-4637`): the executor left the
/// scrubbed driver text, and the foreground, which has the translator, localizes the known messages.
fn translate_redis_errors(resp: &mut ExecuteResponse, t: crate::i18n::Translate) {
    let Ok(results) = &mut resp.outcome else { return };
    for item in results.iter_mut().filter(|item| item.execution_error) {
        let Some(crate::grid::CellRef::Str(text)) = item.result.rows.cell(0, 0) else { continue };
        let translated = translate_backend_error(t, text);
        if translated != text {
            item.result = ResultSet::error_result(&translated, None).result;
        }
    }
}

fn first_error(outcome: &Outcome, t: crate::i18n::Translate) -> Option<String> {
    match outcome {
        Outcome::Results(sets) => sets.iter().find(|set| set.is_error).map(|set| error_set_text(set, t)),
        Outcome::Error(set) | Outcome::Undispatched(set) => Some(error_set_text(set, t)),
    }
}

/// One query tab's content: a SQL editor bound to a [`QueryTarget`] (connection, database, schema,
/// catalog) and the result pane of its runs. The executor is the app's (Task 3); the tab owns its
/// id, which is also its client session id.
pub struct QuerySurface {
    tab_id: String,
    target: QueryTarget,
    executor: Executor,
    /// The saved connection of the target, for the title, the editor's dialect and the toolbar.
    connection: Option<ConnectionConfig>,
    /// `tab.title` when the tab has its own (`customTitle`: a multi-table template, a saved file).
    custom_title: Option<String>,
    /// `tab.forceWordWrap` (template tabs).
    force_word_wrap: bool,
    /// The tab is linked to an external SQL file (`externalSqlPath`): Save can write it even when empty.
    external_file: bool,
    editor: Entity<SqlEditor>,
    model: Entity<ResultModel>,
    pane: Entity<ResultPane>,
    toolbar: Entity<EditorToolbar>,
    /// The divider between the editor and the result pane (`Splitpanes horizontal`).
    splitter: Splitter,
    /// The workspace hosts the result pane below every editor group (`SqlEditorWorkspace.vue`, P2.7
    /// Task 5): the surface then draws only its toolbar and editor, and the workspace draws
    /// [`Self::shared_results_parts`].
    shared_results: bool,
    run_state: TabRunState,
    execution: Option<Running>,
    /// The page fetch in flight (`paginate`), by sequence number. A new run, or another page
    /// request that supersedes it, clears it; its answer is then dropped.
    paging: Option<u64>,
    next_page_seq: u64,
    /// The database sort of the displayed result, if any.
    db_sort: Option<DatabaseSort>,
    /// `close_session` ran: a transaction a late answer brings is rolled back, never adopted.
    closed: bool,
    /// The result runtime cache's view of this tab (P2.7 Task 7).
    cache: CacheTracking,
    /// The parameter step in flight (Ruling R4: a newer request drops an older one's answer).
    param_generation: u64,
    /// The open execution target picker, its subscription and whether it runs in a new result.
    picker: Option<(Entity<TargetPicker>, Subscription)>,
    /// The SQL and offset of the last batch (`batchSqlRecoverySql`).
    batch_source: Option<BatchSource>,
    /// Preview changes in flight (its column lookup and preview build).
    preview_task: Task<()>,
    /// The explain run's backend (tests inject a fake).
    explain_backend: Rc<dyn ExplainBackend>,
    /// The Redis MONITOR run in progress (P5.4 Task 5) and where its stream comes from (tests inject a fake).
    monitor: Option<redis_monitor::MonitorState>,
    monitor_source: Option<Rc<dyn crate::redis::monitor::source::MonitorSource>>,
    _monitor_task: Task<()>,
    _subscriptions: Vec<Subscription>,
    _load_schema: Task<()>,
    _progress_task: Task<()>,
    _cancel_task: Task<()>,
}

impl EventEmitter<QuerySurfaceEvent> for QuerySurface {}

/// The ConnectionConfig of the fixture session (title `fixture.sqlite@main`).
fn fixture_connection(connection_id: &str) -> Option<ConnectionConfig> {
    serde_json::from_value(serde_json::json!({
        "id": connection_id, "name": super::fixture::FIXTURE_FILE, "db_type": "sqlite", "host": "", "port": 0,
        "username": "", "password": "",
    }))
    .ok()
}

impl QuerySurface {
    /// A query tab for `target`. The editor schema loads for the target when the connection is
    /// open; call [`Self::reload_schema`] once it is.
    pub fn new(
        target: QueryTarget,
        executor: Executor,
        initial_sql: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let behavior = editor_behavior(cx);
        let editor = cx.new(|cx| SqlEditor::with_behavior(&behavior, window, cx));
        editor.update(cx, |editor, cx| editor.set_text(initial_sql, window, cx));
        let settings = editor_settings(cx);
        let auto_keep = settings.strict_true("defaultAutoKeepResults");
        let display_mode =
            RunDisplayMode::from_setting(&settings.enum_or_default("resultRunDisplayMode", &["tabs", "list"]));
        let model = cx.new(|_| ResultModel::new(auto_keep, display_mode));
        model.update(cx, |model, _| model.set_connection_id(Some(target.connection_id.clone())));
        let pane = cx.new(|cx| ResultPane::new(model.clone(), window, cx));
        // `:count-total-rows="() => queryStore.countTabResultRows(activeTab.id)"` (`CA:1924`).
        let surface = cx.weak_entity();
        let count: CountProvider = std::rc::Rc::new(move |cx: &mut App| {
            surface.update(cx, |this, cx| this.count_total_rows(cx)).unwrap_or_else(|_| Task::ready(Ok(None)))
        });
        pane.update(cx, |pane, _| pane.set_count_handler(Some(count)));
        // An editable result saves through this tab's executor and inside its open manual
        // transaction (`:manual-transaction-session-id="activeTab.txnSessionId"`, `CA:1909`), read
        // when the save starts (P2.6 Task 6).
        let tab = cx.weak_entity();
        let manual_txn: std::rc::Rc<dyn Fn(&App) -> Option<String>> =
            std::rc::Rc::new(move |cx: &App| tab.upgrade().and_then(|tab| tab.read(cx).run_state.txn_session.clone()));
        let binding = crate::grid::edit::save::SaveBinding { executor: executor.clone(), manual_txn: Some(manual_txn) };
        pane.update(cx, |pane, cx| pane.set_save_binding(Some(binding), cx));
        pane.update(cx, |pane, _| {
            pane.set_edit_context(Some(crate::query::result_pane::QueryEditContext {
                connection_id: target.connection_id.clone(),
                database: target.database.clone(),
                schema: target.schema.clone(),
                config: None,
                identifier_quote: None,
            }))
        });
        let toolbar = cx.new(|cx| EditorToolbar::new(Arc::new(executor.clone()), target.clone(), window, cx));
        let explain_backend: Rc<dyn ExplainBackend> = Rc::new(CoreExplainBackend::new(executor.clone()));

        let mut subscriptions = vec![
            cx.subscribe_in(&editor, window, |this, _, _: &RunQuery, window, cx| this.run(window, cx)),
            cx.subscribe_in(&editor, window, |this, _, _: &RunQueryInNewResult, window, cx| {
                this.run_in_new_result(window, cx)
            }),
            // A user SQL shortcut (`emitExecutionRequest(sql)`, `QueryEditor.vue:2214`): the
            // resolved SQL runs as a Run does (`tryExecute`: `@set`, parameters, guards).
            cx.subscribe(&editor, |this, _, request: &RunSqlShortcutRequest, cx| {
                this.run_source(RunSource::Text(request.0.clone()), false, cx).detach();
            }),
            // `explainSql` (`Mod+E`, QE:2232-2241): gated by `canExplain` (`CA:1344`).
            cx.subscribe_in(&editor, window, |this, _, _: &ExplainSqlRequest, window, cx| {
                if this.can_explain(cx) {
                    this.explain(window, cx);
                }
            }),
            // A gutter play button (`executeSqlStatementFromGutter`, QE:1961): that statement.
            cx.subscribe(&editor, |this, _, request: &RunStatementRequest, cx| {
                this.run_statement(request, cx).detach();
            }),
            // The editor context menu's requests (QE:1990-2027, 1888).
            cx.subscribe_in(&editor, window, |this, _, request: &EditorContextRequest, window, cx| {
                this.on_context_request(request, window, cx)
            }),
            // The text decides Run's enabled state, Preview and Save.
            cx.subscribe(&editor, |this, _, _: &TextChanged, cx| {
                this.sync_toolbar(cx);
                cx.emit(QuerySurfaceEvent::SqlChanged);
            }),
            cx.subscribe_in(&toolbar, window, |this, _, event: &ToolbarEvent, window, cx| {
                this.on_toolbar(event, window, cx)
            }),
            cx.subscribe_in(&pane, window, |this, _, event: &ResultPaneEvent, window, cx| {
                this.on_pane(event, window, cx)
            }),
            // The model is where executing / cancelling live; the tab state and the toolbar follow it.
            // The result cache follows every change of the results (P2.7 Task 7).
            cx.observe(&model, |this, _, cx| {
                this.sync_explaining(cx);
                this.sync_from_results(cx);
                this.sync_result_cache(cx);
                cx.notify();
            }),
        ];
        // `EditorSettings` changes (Settings page, later phases) re-apply the
        // line numbers / wrap / auto-close behavior, as QueryEditor.vue's
        // compartments do.
        if cx.try_global::<EditorSettingsView>().is_some() {
            subscriptions.push(cx.observe_global_in::<EditorSettingsView>(window, |this, window, cx| {
                this.apply_behavior(window, cx);
            }));
        }

        window.focus(&editor.focus_handle(cx), cx);
        let mut surface = Self {
            tab_id: uuid::Uuid::new_v4().to_string(),
            target,
            executor,
            connection: None,
            custom_title: None,
            force_word_wrap: false,
            external_file: false,
            editor,
            model,
            pane,
            toolbar,
            splitter: Splitter::new(
                SplitAxis::Rows,
                RESULTS_PANE_MIN_PERCENT / 100.,
                RESULTS_PANE_MAX_PERCENT / 100.,
                cx,
            ),
            shared_results: false,
            run_state: TabRunState::default(),
            execution: None,
            paging: None,
            next_page_seq: 0,
            db_sort: None,
            closed: false,
            cache: CacheTracking::default(),
            param_generation: 0,
            picker: None,
            batch_source: None,
            preview_task: Task::ready(()),
            explain_backend,
            monitor: None,
            monitor_source: None,
            _monitor_task: Task::ready(()),
            _subscriptions: subscriptions,
            _load_schema: Task::ready(()),
            _progress_task: Task::ready(()),
            _cancel_task: Task::ready(()),
        };
        // The result grids key their column widths on this tab (`resultGridColumnWidthCacheKey`).
        let tab_id = surface.tab_id.clone();
        surface.pane.update(cx, |pane, _| pane.set_tab_id(Some(tab_id)));
        surface.reload_schema(cx);
        surface.sync_toolbar(cx);
        surface
    }

    pub fn toolbar(&self) -> &Entity<EditorToolbar> {
        &self.toolbar
    }

    /// The tab fields the toolbar shows.
    pub fn run_state(&self) -> &TabRunState {
        &self.run_state
    }

    /// The tab's results and output state.
    pub fn result_model(&self) -> &Entity<ResultModel> {
        &self.model
    }

    /// The result pane view.
    pub fn result_pane(&self) -> &Entity<ResultPane> {
        &self.pane
    }

    /// The tab's results (`tab.result*`, `tab.resultRuns`).
    pub fn results<'a>(&self, cx: &'a App) -> &'a QueryResults {
        self.model.read(cx).results()
    }

    /// `activeOutputView`.
    pub fn output_view(&self, cx: &App) -> OutputView {
        self.model.read(cx).view()
    }

    pub fn set_output_view(&mut self, view: OutputView, cx: &mut Context<Self>) {
        self.model.update(cx, |model, cx| model.set_view(view, cx));
    }

    /// Whether the tab is executing (`tab.isExecuting`).
    pub fn is_executing(&self, cx: &App) -> bool {
        self.model.read(cx).results().is_executing()
    }

    /// Whether the tab is explaining (`tab.isExplaining`).
    pub fn is_explaining(&self, cx: &App) -> bool {
        self.model.read(cx).explain().explaining
    }

    /// `canExplain` (`ContentArea.vue:1344`): idle, and `executableSql.trim()` is not empty. Vue's
    /// `executableSql` is the trimmed selection, else the whole document (`resolveExecutableSql`,
    /// `sqlExecutionTarget.ts:52-61`, `mode === "current"` included): the cursor's statement plays
    /// no part, so a blank line between statements leaves Explain enabled.
    fn can_explain(&self, cx: &App) -> bool {
        !self.is_executing(cx) && !self.is_explaining(cx) && !editor_sql_blank(&self.editor.read(cx).text(cx))
    }

    /// Tests inject a fake backend.
    pub fn set_explain_backend(&mut self, backend: Rc<dyn ExplainBackend>) {
        self.explain_backend = backend;
    }

    /// Updates the run fields (`txnSessionId`, `autoCommit` ...); the toolbar and the result pane follow.
    pub fn update_run_state(&mut self, update: impl FnOnce(&mut TabRunState), cx: &mut Context<Self>) {
        let auto_commit = self.run_state.auto_commit;
        update(&mut self.run_state);
        if self.run_state.auto_commit != auto_commit {
            let auto_commit = self.run_state.auto_commit;
            self.model.update(cx, |model, cx| model.set_auto_commit(auto_commit, cx));
        }
        self.sync_toolbar(cx);
        cx.notify();
    }

    /// Mirrors `isExecuting` / `isCancelling` of the results into the tab state and the toolbar.
    fn sync_from_results(&mut self, cx: &mut Context<Self>) {
        let (executing, cancelling) = {
            let results = self.model.read(cx).results();
            (results.is_executing(), results.is_cancelling())
        };
        if executing == self.run_state.executing && cancelling == self.run_state.cancelling {
            return;
        }
        self.update_run_state(
            |state| {
                state.executing = executing;
                state.cancelling = cancelling;
            },
            cx,
        );
        cx.emit(QuerySurfaceEvent::ExecutionStateChanged);
    }

    /// The database control turns destructive and shakes (`databaseRequiredSignal`).
    pub fn signal_database_required(&mut self, cx: &mut Context<Self>) {
        self.toolbar.update(cx, |toolbar, cx| toolbar.signal_database_required(cx));
    }

    /// Pushes the tab state and the editor text's effect to the toolbar.
    fn sync_toolbar(&mut self, cx: &mut Context<Self>) {
        let text = self.editor.read(cx).text(cx);
        let state = ToolbarState {
            executing: self.run_state.executing,
            cancelling: self.run_state.cancelling,
            sql_empty: editor_sql_blank(&text),
            auto_commit: self.run_state.auto_commit,
            txn_session: self.run_state.txn_session.is_some(),
            txn_auto_rolled_back: self.run_state.txn_auto_rolled_back,
            run_supported: self.run_enabled(),
            previewable_dml: looks_like_dml(&text),
            // `canSaveSqlTab`: an external file or non-blank SQL.
            can_save: self.external_file || !text.trim().is_empty(),
            external_file: self.external_file,
            text_blank: text.trim().is_empty(),
            explaining: self.run_state.explaining,
        };
        let has_sql = !text.trim().is_empty();
        self.toolbar.update(cx, |toolbar, cx| toolbar.set_state(state, cx));
        self.model.update(cx, |model, cx| model.set_editor_has_sql(has_sql, cx));
    }

    /// The tab is (no longer) linked to an external SQL file: the Save tooltip and state follow.
    pub fn set_external_file(&mut self, linked: bool, cx: &mut Context<Self>) {
        if self.external_file != linked {
            self.external_file = linked;
            self.sync_toolbar(cx);
        }
    }

    /// The saved connections and sidebar layout the toolbar's connection picker lists.
    pub fn set_connection_list(
        &mut self,
        configs: &[ConnectionConfig],
        layout: Option<&serde_json::Value>,
        cx: &mut Context<Self>,
    ) {
        self.toolbar.update(cx, |toolbar, cx| toolbar.set_connection_list(configs, layout, cx));
    }

    /// The toolbar's requests: what the tab can do alone is done here, the rest goes to the workspace.
    fn on_toolbar(&mut self, event: &ToolbarEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            // A click Run may open the execution target picker (`requestExecute()`, QE:972).
            ToolbarEvent::Run => self.run_with_picker(window, cx),
            // `emit("previewChanges")` → `requestPreviewChanges()` (QE:1572).
            ToolbarEvent::PreviewChanges => self.request_preview_changes(None, window, cx),
            // `onExecuteClick` while executing (`ET:367-389`).
            ToolbarEvent::Cancel => self.cancel(cx),
            // `emit('explain')` (`ET:428`).
            ToolbarEvent::Explain => self.explain(window, cx),
            // `update:explainMode`: one app-wide flag (R6).
            ToolbarEvent::ToggleExplainMode => toggle_explain_mode(cx),
            ToolbarEvent::ChangeDatabase(database) => self.update_database(database.clone(), cx),
            ToolbarEvent::ChangeSchema(schema) => {
                let mut target = self.target.clone();
                target.schema = schema.clone();
                self.set_target(target, cx);
            }
            ToolbarEvent::ChangeCatalog { catalog, database } => {
                let mut target = self.target.clone();
                target.catalog = catalog.clone();
                target.database = database.clone();
                target.schema = None;
                self.set_target(target, cx);
            }
            // `formatSql` / `compressSql` (`App.vue` → `QueryEditor` `formatCurrentSql` / `compressCurrentSql`).
            ToolbarEvent::Format => self.editor.update(cx, |editor, cx| editor.format_sql(window, cx)),
            ToolbarEvent::Compress => self.editor.update(cx, |editor, cx| editor.compress_sql(window, cx)),
            // `pasteSqlInCondition` (`EditorGroup.vue:205` → `QueryEditor` `pasteClipboardAsSqlInCondition`).
            ToolbarEvent::ExPaste => {
                self.editor.update(cx, |editor, cx| editor.paste_in_condition(window, cx));
            }
            ToolbarEvent::ToggleAutoCommit => self.toggle_auto_commit(cx),
            ToolbarEvent::Commit => self.finish_transaction(true, cx),
            ToolbarEvent::Rollback => self.finish_transaction(false, cx),
            ToolbarEvent::DismissTxnRolledBack => {
                self.update_run_state(|state| state.txn_auto_rolled_back = false, cx);
            }
            ToolbarEvent::ChangeConnection(_)
            | ToolbarEvent::Save
            | ToolbarEvent::OpenSql
            | ToolbarEvent::SetDefaultDatabase
            | ToolbarEvent::ClearDefaultDatabase => cx.emit(QuerySurfaceEvent::Toolbar(event.clone())),
        }
    }

    /// The result pane's requests: Stop goes to the executor, the timeout actions to the workspace.
    fn on_pane(&mut self, event: &ResultPaneEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            ResultPaneEvent::Cancel => self.cancel(cx),
            ResultPaneEvent::Paginate { index, offset, limit } => {
                self.paginate(PageRequest { index: *index, offset: *offset, limit: *limit }, cx).detach()
            }
            // A query tab ignores the grid's offset and limit (`useDataGridActions.ts:317-364`).
            ResultPaneEvent::Reload { .. } => self.reload(cx).detach(),
            ResultPaneEvent::SortDatabase { column, column_index, direction, .. } => {
                self.sort_database(column.clone(), *column_index, *direction, cx).detach()
            }
            ResultPaneEvent::ChangeTimeout { connection_id, .. } => {
                cx.emit(QuerySurfaceEvent::ChangeTimeout { connection_id: connection_id.clone() })
            }
            ResultPaneEvent::LoadRun(id) => self.load_run(*id, true, cx),
            ResultPaneEvent::ReexecuteEvicted => self.reload_evicted(true, cx),
            // `previewStatementRange` (`CA:1149`, `:1165`, `:1265`) and `focusStatementRange`.
            ResultPaneEvent::PreviewStatement(range) => {
                self.preview_statement_range(range.map(|(from, to)| from..to), false, window, cx)
            }
            ResultPaneEvent::PreviewSummaryStatement { from, to } => {
                self.preview_statement_range(Some(*from..*to), false, window, cx)
            }
            ResultPaneEvent::FocusStatement { from, to } => {
                self.preview_statement_range(Some(*from..*to), true, window, cx)
            }
            ResultPaneEvent::BatchRecovery(action) => self.recover_batch(*action, cx),
        }
    }

    /// `setAutoCommit(id, !autoCommit)` (`queryStore.ts:4133`): leaving manual mode rolls an open
    /// transaction back, else only the session fields are cleared.
    fn toggle_auto_commit(&mut self, cx: &mut Context<Self>) {
        let was_manual = !self.run_state.auto_commit;
        let to_auto = was_manual;
        let session = self.run_state.txn_session.clone();
        self.update_run_state(
            |state| {
                state.auto_commit = to_auto;
                if to_auto && was_manual {
                    state.txn_session = None;
                }
            },
            cx,
        );
        if let (true, true, Some(session)) = (to_auto, was_manual, session) {
            self.end_session(session, false, cx);
        }
    }

    /// `commitTransaction` / `rollbackTransaction`: the call is made, and the session is cleared whatever
    /// it returns (`finally { clearManualTransactionSession }`).
    fn finish_transaction(&mut self, commit: bool, cx: &mut Context<Self>) {
        let Some(session) = self.run_state.txn_session.clone() else { return };
        self.update_run_state(|state| state.txn_session = None, cx);
        self.end_session(session, commit, cx);
    }

    /// Commits or rolls back `session`. Detached (`void` in Vue): a second call, or the tab going
    /// away, never drops a commit or a rollback half way.
    fn end_session(&mut self, session: String, commit: bool, cx: &mut Context<Self>) {
        let executor = self.executor.clone();
        cx.spawn(async move |_, _| {
            let result = if commit { executor.commit(&session).await } else { executor.rollback(&session).await };
            if let Err(error) = result {
                eprintln!("DBX_GPUI transaction-end-error {error}");
            }
        })
        .detach();
    }

    /// The fixture surface (`DBX_GPUI_FIXTURE=1`, memory scenarios, tests): the session's own
    /// connection and database.
    pub fn for_fixture(session: &CoreSession, initial_sql: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let target = QueryTarget {
            connection_id: session.connection_id.clone(),
            database: session.database.clone(),
            schema: None,
            catalog: None,
        };
        let executor = Executor::new(session.state.clone(), session.state.storage.clone());
        let mut surface = Self::new(target, executor, initial_sql, window, cx);
        let connection = fixture_connection(&session.connection_id);
        surface.toolbar.update(cx, |toolbar, cx| toolbar.set_connection(connection.clone(), cx));
        surface.connection = connection;
        surface
    }

    pub fn editor(&self) -> &Entity<SqlEditor> {
        &self.editor
    }

    /// The tab's uuid, also its client session id (`tabClientSessionId`).
    pub fn tab_id(&self) -> &str {
        &self.tab_id
    }

    pub fn target(&self) -> &QueryTarget {
        &self.target
    }

    pub fn executor(&self) -> &Executor {
        &self.executor
    }

    /// `updateDatabase` and its siblings: the tab points at `target` from now on and the editor
    /// schema reloads for it. What the old target held goes first ([`Self::leave_target`]).
    pub fn set_target(&mut self, target: QueryTarget, cx: &mut Context<Self>) {
        self.move_to(target, true, cx);
    }

    /// [`Self::set_target`]; `clear_results` is false only for a SQL Server `USE` the run itself
    /// made, whose result stays on screen (`queryStore.ts:6635-6640`).
    fn move_to(&mut self, target: QueryTarget, clear_results: bool, cx: &mut Context<Self>) {
        if self.target == target {
            return;
        }
        let previous = std::mem::replace(&mut self.target, target.clone());
        self.leave_target(&previous, clear_results, cx);
        let connection_id = target.connection_id.clone();
        self.model.update(cx, |model, _| model.set_connection_id(Some(connection_id)));
        self.sync_edit_context(cx);
        self.toolbar.update(cx, |toolbar, cx| toolbar.set_target(target, cx));
        self.reload_schema(cx);
        // P5.4: a Redis tab's editor completes and marks from the new target.
        crate::editor::redis_completion::sync_source(
            &self.editor,
            self.connection.as_ref().and_then(effective_type),
            &self.target,
            cx,
        );
        cx.notify();
    }

    /// The target moved off `previous` (`updateDatabase` / `updateCatalog` / `updateSchema` /
    /// `updateConnection`, `queryStore.ts:4461-4535`):
    ///
    /// - `rollbackTabTransaction`: the open manual transaction is rolled back and forgotten, so the
    ///   next statement runs on the new target, the one the guards check. A connection change also
    ///   resets `autoCommit` to the new-tab default (auto: the GPUI tab has no
    ///   `defaultTransactionMode` yet, see parity-gaps "New tab transaction mode").
    /// - a connection, database or catalog change closes the tab's client sessions on the old
    ///   target (`closeClientConnectionSession`) and clears the displayed result
    ///   (`clearResultPayload`, `lastExecutedSql`, `resultBaseSql`); a schema change does so only
    ///   when it clears the schema of a `CLEARABLE_QUERY_SCHEMA_TYPES` connection
    ///   (`queueTabSessionReset`).
    fn leave_target(&mut self, previous: &QueryTarget, clear_results: bool, cx: &mut Context<Self>) {
        let connection_changed = previous.connection_id != self.target.connection_id;
        let pool_changed =
            connection_changed || previous.database != self.target.database || previous.catalog != self.target.catalog;
        let clears_schema = previous.schema.is_some()
            && self.target.schema.is_none()
            && self.connection.as_ref().is_some_and(|config| {
                matches!(config.db_type.as_str(), "oracle" | "dameng" | "gaussdb" | "oceanbase-oracle")
            });

        let session = self.run_state.txn_session.clone();
        self.update_run_state(
            |state| {
                state.txn_session = None;
                state.txn_auto_rolled_back = false;
                if connection_changed {
                    state.auto_commit = true;
                }
            },
            cx,
        );
        if let Some(session) = session {
            self.end_session(session, false, cx);
        }

        if pool_changed || clears_schema {
            let executor = self.executor.clone();
            let (tab_id, previous) = (self.tab_id.clone(), previous.clone());
            cx.spawn(async move |_, _| executor.close_client_sessions(&tab_id, &previous).await).detach();
            if clear_results {
                self.model.update(cx, |model, cx| model.update_results(cx, |results| results.clear_target_payload()));
                // `clearExplain` sits next to `clearResultPayload` in every target change (`QS:4474`,
                // `:4493`, `:4509`, `:4532`); it never asks the backend to cancel.
                self.update_explain(ExplainState::clear, cx);
            }
        }
    }

    /// `queryStore.updateConnection(id, connectionId, database)`: the tab points at another
    /// connection, on `database`, with no schema or catalog.
    pub fn change_connection(
        &mut self,
        target: QueryTarget,
        connection: Option<ConnectionConfig>,
        cx: &mut Context<Self>,
    ) {
        self.set_connection(connection, cx);
        self.set_target(target, cx);
    }

    /// `queryStore.updateSchema(id, schema)`.
    pub fn update_schema(&mut self, schema: Option<String>, cx: &mut Context<Self>) {
        let mut target = self.target.clone();
        target.schema = schema;
        self.set_target(target, cx);
    }

    /// The saved connection of the target (`connectionStore.getConfig(tab.connectionId)`).
    pub fn connection(&self, _cx: &App) -> Option<ConnectionConfig> {
        self.connection.clone()
    }

    /// Sets the saved connection (the workspace keeps it current when the connections reload). The
    /// editor takes the connection's dialect for Enter.
    pub fn set_connection(&mut self, connection: Option<ConnectionConfig>, cx: &mut Context<Self>) {
        let db_type = connection.as_ref().and_then(effective_type);
        self.connection = connection.clone();
        self.editor.update(cx, |editor, cx| editor.set_database_type(db_type, cx));
        crate::editor::redis_completion::sync_source(&self.editor, db_type, &self.target, cx);
        // The result grids' `resolvedDatabaseType` (`DG:702`).
        self.model.update(cx, |model, _| model.set_db_type(db_type));
        self.sync_edit_context(cx);
        self.toolbar.update(cx, |toolbar, cx| toolbar.set_connection(connection, cx));
        self.sync_toolbar(cx);
        cx.notify();
    }

    /// What the result pane's editability analysis reads of the tab (`tab.database`, `tab.schema`,
    /// the connection; `resolveEditableSourceMetadataTarget`, `QS:4844-4904`).
    fn sync_edit_context(&mut self, cx: &mut Context<Self>) {
        let context = crate::query::result_pane::QueryEditContext {
            connection_id: self.target.connection_id.clone(),
            database: self.target.database.clone(),
            schema: self.target.schema.clone(),
            config: self.connection.clone(),
            identifier_quote: None,
        };
        self.pane.update(cx, |pane, _| pane.set_edit_context(Some(context)));
    }

    pub fn custom_title(&self) -> Option<&str> {
        self.custom_title.as_deref()
    }

    pub fn set_custom_title(&mut self, title: Option<String>, cx: &mut Context<Self>) {
        self.custom_title = title;
        cx.notify();
    }

    /// `tab.forceWordWrap` (`openSqlTemplateTab`): the editor wraps whatever the setting says.
    pub fn set_force_word_wrap(&mut self, force: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.force_word_wrap = force;
        self.apply_behavior(window, cx);
    }

    pub fn force_word_wrap(&self) -> bool {
        self.force_word_wrap
    }

    fn apply_behavior(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut behavior = editor_behavior(cx);
        behavior.word_wrap |= self.force_word_wrap;
        self.editor.update(cx, |editor, cx| editor.set_behavior(&behavior, window, cx));
    }

    /// Replaces the editor text (`updateSql`).
    pub fn set_sql(&mut self, sql: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| editor.set_text(sql, window, cx));
        self.sync_toolbar(cx);
        cx.emit(QuerySurfaceEvent::SqlChanged);
    }

    /// The editor text (`tab.sql`).
    pub fn sql(&self, cx: &App) -> String {
        self.editor.read(cx).text(cx)
    }

    /// `markTabClean` (`QS:3237`): the text counts as saved; the owner sets `originalSql = sql`.
    pub fn mark_clean(&mut self, cx: &mut Context<Self>) {
        cx.emit(QuerySurfaceEvent::MarkedClean);
    }

    /// `updateDatabase(id, database)`: another database means no schema (`tab.schema = undefined`);
    /// the same one changes nothing.
    pub fn update_database(&mut self, database: String, cx: &mut Context<Self>) {
        if self.target.database == database {
            return;
        }
        let mut target = self.target.clone();
        target.database = database;
        target.schema = None;
        self.set_target(target, cx);
    }

    /// The caret goes to the end of the text (`editorSelection = { anchor: len, head: len }`).
    pub fn place_caret_at_end(&self, cx: &mut Context<Self>) {
        let end = self.editor.read(cx).text(cx).len();
        self.editor.update(cx, |editor, cx| editor.select(end..end, cx));
    }

    /// A restored tab keeps its saved id (P2.7 Task 6): the id is also the client session id and the key
    /// of the result grids' column-width cache. Only valid before the tab runs anything.
    pub fn restore_tab_id(&mut self, id: String, cx: &mut Context<Self>) {
        self.pane.update(cx, |pane, _| pane.set_tab_id(Some(id.clone())));
        self.tab_id = id;
    }

    /// `tab.editorSelection` / `tab.editorViewport` as saved with the open tab (`OTP:149-217`): the
    /// selection in UTF-16 units, the scroll in pixels.
    pub fn editor_state(
        &self,
        cx: &App,
    ) -> (crate::saved_sql::positions::Selection, crate::saved_sql::positions::Viewport) {
        use crate::saved_sql::positions::{Selection, Viewport};
        use crate::tabs::persist::byte_to_utf16;
        let editor = self.editor.read(cx);
        let text = editor.text(cx);
        let range = editor.selection(cx);
        let (scroll_top, scroll_left) = editor.viewport(cx);
        (
            Selection { anchor: byte_to_utf16(&text, range.start), head: byte_to_utf16(&text, range.end) },
            Viewport { scroll_top, scroll_left },
        )
    }

    /// The inverse of [`Self::editor_state`], clamped to the text by the caller (`OTP:116-132`).
    pub fn restore_editor_state(
        &mut self,
        selection: Option<crate::saved_sql::positions::Selection>,
        viewport: Option<crate::saved_sql::positions::Viewport>,
        cx: &mut Context<Self>,
    ) {
        use crate::tabs::persist::utf16_to_byte;
        self.editor.update(cx, |editor, cx| {
            if let Some(selection) = selection {
                let text = editor.text(cx);
                let (a, b) = (utf16_to_byte(&text, selection.anchor), utf16_to_byte(&text, selection.head));
                editor.select(a.min(b)..a.max(b), cx);
            }
            if let Some(viewport) = viewport {
                editor.set_viewport(viewport.scroll_top, viewport.scroll_left, cx);
            }
        });
    }

    /// `tab.uiState` of a query tab: the output view and whether the result pane is open
    /// (`lib/tabs/tabUiState.ts`). Profile is a later phase, so only five views exist.
    pub fn ui_state(&self, cx: &App) -> serde_json::Value {
        let model = self.model.read(cx);
        let view = match model.view() {
            OutputView::Result => "result",
            OutputView::Summary => "summary",
            OutputView::Chart => "chart",
            OutputView::Messages => "messages",
            OutputView::Explain => "explain",
        };
        serde_json::json!({ "activeOutputView": view, "resultPaneOpen": model.pane_open() })
    }

    /// Applies a restored `uiState` (`activeOutputView`, `resultPaneOpen`); a view this build has no
    /// surface for (`profile`) is ignored.
    pub fn restore_ui_state(&mut self, ui: &serde_json::Value, cx: &mut Context<Self>) {
        let view = match ui.get("activeOutputView").and_then(serde_json::Value::as_str) {
            Some("result") => Some(OutputView::Result),
            Some("summary") => Some(OutputView::Summary),
            Some("chart") => Some(OutputView::Chart),
            Some("messages") => Some(OutputView::Messages),
            // `explainPlan` is never persisted (R5): the restored view shows `explain.empty`.
            Some("explain") => Some(OutputView::Explain),
            _ => None,
        };
        let open = ui.get("resultPaneOpen").and_then(serde_json::Value::as_bool);
        self.model.update(cx, |model, cx| {
            if let Some(view) = view {
                model.set_view(view, cx);
            }
            if let Some(open) = open {
                model.set_pane_open(open, cx);
            }
        });
    }

    /// `tab.autoCommit` restored from the saved tab (`applyRestoredOpenTabs`). A manual-commit tab has
    /// no transaction yet: it opens one on its next run, as a tab switched to manual mode does.
    pub fn restore_auto_commit(&mut self, auto_commit: bool, cx: &mut Context<Self>) {
        self.update_run_state(|state| state.auto_commit = auto_commit, cx);
    }

    /// `tab.lastExecutedSql` restored from the saved tab.
    pub fn restore_last_executed_sql(&mut self, sql: String, cx: &mut Context<Self>) {
        self.model.update(cx, |model, cx| model.update_results(cx, |results| results.restore_last_executed_sql(sql)));
    }

    /// Loads the completion schema of the target. Needs the connection to be open; a failure keeps
    /// the schema the editor has.
    pub fn reload_schema(&mut self, cx: &mut Context<Self>) {
        let state = self.executor.state().clone();
        let target = self.target.clone();
        let editor = self.editor.clone();
        // R4: a load superseded by a newer one never lands (and replacing the task drops it).
        // The hover and the INSERT hints load table metadata from the same connection (Task 7b).
        let source = crate::editor::insert_hints::MetadataSource { state: state.clone(), target: target.clone() };
        editor.update(cx, |editor, cx| editor.set_metadata_source(source, cx));
        let generation = editor.update(cx, |editor, _| editor.begin_schema_load());
        self._load_schema = cx.spawn(async move |_, cx| {
            // Boxed: the nested dbx-core future types overflow rustc's
            // layout query depth when inlined into GPUI's spawn wrapper.
            if let Ok(schema) = Box::pin(SchemaCache::load(state, &target)).await {
                let _ = editor.update(cx, |editor, _| editor.set_schema_for(generation, schema));
            }
        });
    }

    /// `tabDisplayTitle` of this tab (`compact` is `compactTabTitle`).
    pub fn title(&self, compact: bool, cx: &App) -> SharedString {
        let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
        tab_title(&self.target, self.connection.as_ref(), self.custom_title.as_deref(), compact, &translate).into()
    }

    /// The toolbar's connection label: the saved name, else the id.
    pub fn connection_label(&self) -> SharedString {
        connection_display_name(self.connection.as_ref(), &self.target.connection_id).into()
    }

    /// The toolbar's database label (`databaseDisplayNameForTab`).
    pub fn database_label(&self, cx: &App) -> SharedString {
        let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
        database_display_name(self.connection.as_ref(), &self.target.database, &translate).into()
    }

    /// The run path of this tab's connection (`rules::run_family`).
    fn run_family(&self) -> RunFamily {
        rules::run_family(self.connection.as_ref())
    }

    /// Whether Run works: SQL and Redis connections (the other families run from their own plan). A
    /// tab whose connection is unknown keeps Run enabled, as the fixture's.
    pub fn run_enabled(&self) -> bool {
        self.run_family() != RunFamily::Other
    }

    // ---- running ----

    /// Run from the keyboard (`Mod+Enter`, `requestExecute({ bypassPicker: true })`, QE:2228): the
    /// selection, else the statement the execute mode picks (`requestExecuteFromView`, QE:984-1024).
    pub fn run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run_resolved(false, true, window, cx);
    }

    /// Run in a new result (`Mod+\`, `requestExecuteInNewResultTab`: never the picker).
    pub fn run_in_new_result(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run_resolved(true, true, window, cx);
    }

    /// Run from a click (the toolbar, the context menu: `requestExecute()`): with
    /// `showExecutionTargetPicker` and more than one target the picker opens instead.
    pub fn run_with_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run_resolved(false, false, window, cx);
    }

    fn run_resolved(
        &mut self,
        open_in_new_result: bool,
        bypass_picker: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The editor shortcut is blocked while the tab executes (the toolbar button is Stop then).
        if !self.run_enabled() || self.is_executing(cx) {
            return;
        }
        let settings = RunSettings::read(&self.target.connection_id, cx);
        let db_type = self.connection.as_ref().and_then(effective_type);
        let (text, selection, cursor) = {
            let editor = self.editor.read(cx);
            (editor.text(cx), editor.selection(cx), editor.cursor(cx))
        };
        // A selection, or a database without statement targets: the snapshot of the view.
        if !selection.is_empty() || !rules::supports_execution_target_picker(db_type) {
            let selected = text.get(selection.clone()).unwrap_or_default();
            let source = match snapshot_for_range(selected, selection.start) {
                Some((resolved, offset)) => {
                    RunSource::Snapshot { resolved, selection_offset: Some(offset), declaration_end: selection.end }
                }
                None => RunSource::Snapshot {
                    resolved: text.clone(),
                    selection_offset: None,
                    declaration_end: selection.end,
                },
            };
            self.run_source(source, open_in_new_result, cx).detach();
            return;
        }
        let candidates = rules::execution_candidates(&text, cursor, db_type);
        if candidates.is_empty() {
            if settings.execute_mode == ExecuteMode::Current {
                Toast::show(t(cx, "editor.noExecutableStatementAtCursor"), NO_STATEMENT_TOAST, cx);
            }
            return;
        }
        let Some(candidate) =
            rules::execution_candidate_for_mode(&candidates, settings.execute_mode, settings.execute_all_on_blank_line)
                .cloned()
        else {
            Toast::show(t(cx, "editor.noExecutableStatementAtCursor"), NO_STATEMENT_TOAST, cx);
            return;
        };
        let picker_on = editor_settings(cx).flag_or_default("showExecutionTargetPicker");
        if !bypass_picker && picker_on && rules::has_multiple_execution_targets(&text, db_type) {
            self.open_target_picker(candidates, window, cx);
            return;
        }
        self.run_candidate(&candidate, open_in_new_result, cx).detach();
    }

    /// `sqlExecutionSnapshotForRange(view, candidate)` run through `tryExecute`.
    fn run_candidate(
        &mut self,
        candidate: &rules::ExecutionCandidate,
        open_in_new_result: bool,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        let source = match snapshot_for_range(&candidate.sql, candidate.from) {
            Some((resolved, offset)) => {
                RunSource::Snapshot { resolved, selection_offset: Some(offset), declaration_end: candidate.to }
            }
            None => return Task::ready(()),
        };
        self.run_source(source, open_in_new_result, cx)
    }

    /// A gutter play button: that statement, whatever the execute mode.
    pub fn run_statement(&mut self, request: &RunStatementRequest, cx: &mut Context<Self>) -> Task<()> {
        if !self.run_enabled() || self.is_executing(cx) {
            return Task::ready(());
        }
        let Some((resolved, offset)) = snapshot_for_range(&request.sql, request.from) else { return Task::ready(()) };
        let source = RunSource::Snapshot { resolved, selection_offset: Some(offset), declaration_end: request.to };
        self.run_source(source, false, cx)
    }

    /// `tryExecute(source)` (`useSqlExecution.ts:209-235`): the `@set` expansion and the parameter
    /// step (off the foreground thread), the required database, the parameter dialog when the SQL
    /// has placeholders, then [`Self::run_sql`] (the guards and the run). A newer request drops an
    /// older one that is still being prepared (Ruling R4).
    pub fn run_source(&mut self, source: RunSource, open_in_new_result: bool, cx: &mut Context<Self>) -> Task<()> {
        if !self.run_enabled() || self.is_executing(cx) {
            return Task::ready(());
        }
        self.param_generation += 1;
        let generation = self.param_generation;
        let full = self.editor.read(cx).text(cx);
        let connection = self.connection.clone();
        let settings = SubstitutionSettings::read(cx);
        cx.spawn(async move |this, cx| {
            let prepared = cx
                .background_executor()
                .spawn(async move {
                    let input = match &source {
                        RunSource::Text(sql) => {
                            ExecutionInput { resolved: sql, declaration_sql: None, selection_offset: None }
                        }
                        RunSource::Snapshot { resolved, selection_offset, declaration_end } => ExecutionInput {
                            resolved,
                            declaration_sql: Some(full.get(..*declaration_end).unwrap_or(&full)),
                            selection_offset: *selection_offset,
                        },
                    };
                    prepare_execution(input, connection.as_ref(), &settings)
                })
                .await;
            let ready = this.update(cx, |this, cx| {
                if this.param_generation != generation || this.is_executing(cx) || prepared.sql.trim().is_empty() {
                    return false;
                }
                // `requiresDatabaseSelection` comes before the dialog (`SE:226-230`).
                if let Some(config) = &this.connection {
                    if rules::requires_database_selection(Some(&this.target.database), config) {
                        this.signal_database_required(cx);
                        return false;
                    }
                }
                true
            });
            if !matches!(ready, Ok(true)) {
                return;
            }
            let sql = match prepared.dialog {
                Some(request) => match ask_parameters(request, cx).await {
                    Some(sql) => sql,
                    None => return,
                },
                None => prepared.sql,
            };
            let options =
                RunOptions { open_in_new_result, source_offset: prepared.source_offset, ..RunOptions::default() };
            let Ok(task) = this.update(cx, |this, cx| {
                if this.param_generation != generation {
                    return Task::ready(());
                }
                this.run_sql(sql, options, cx)
            }) else {
                return;
            };
            task.await;
        })
    }

    /// The only entry point of a run (`tryExecute` after the SQL is resolved). The returned task
    /// completes when the run has been applied (or was refused); dropping it stops waiting for the
    /// answer but not the query: use [`Self::cancel`] for that.
    pub fn run_sql(&mut self, sql: String, options: RunOptions, cx: &mut Context<Self>) -> Task<()> {
        if !self.run_enabled() || sql.trim().is_empty() || self.is_executing(cx) {
            return Task::ready(());
        }
        // A Redis text with no command (JS `trim` drops what Rust's keeps, a lone BOM) is `return false` in Vue
        // (`QS:5825`): nothing runs and nothing is shown.
        if self.run_family() == RunFamily::Redis && crate::redis::query_run::split_commands(&sql).is_empty() {
            return Task::ready(());
        }
        // `requiresDatabaseSelection` -> `onMissingDatabase`: the database select shakes.
        if let Some(config) = &self.connection {
            if rules::requires_database_selection(Some(&self.target.database), config) {
                self.signal_database_required(cx);
                return Task::ready(());
            }
        }
        let request =
            GuardRequest { sql: sql.clone(), config: self.connection.clone(), database: self.target.database.clone() };
        // The guards judge this target; the SQL may only run on it.
        let guarded = self.target.clone();
        let family = self.run_family();
        cx.spawn(async move |this, cx| {
            // A grid refresh re-runs silently, as Vue does: `onReloadData` calls `executeTabSql`
            // directly, which never reaches the guards of `tryExecute` (owner decision 2026-11-11).
            // The guards still ask on the user's own Run.
            // A batch resume is `executeTabSql` too (`queryStore.resumeBatchSql`): the batch was
            // confirmed when it started.
            let silent = options.refresh || options.resume.is_some();
            if !silent && check_before_run(request, cx).await != GuardDecision::Proceed {
                return;
            }
            let begun = this.update(cx, |this, cx| this.begin_run(sql, family, options, &guarded, cx));
            let Ok(Some((context, request, progress))) = begun else {
                return;
            };
            let executor = match this.read_with(cx, |this, _| this.executor.clone()) {
                Ok(executor) => executor,
                Err(_) => return,
            };
            // MONITOR alone is a stream, not a batch (`QS:5826`): it never reaches the executor.
            if family == RunFamily::Redis && redis_monitor::is_monitor_run(&request.sql) {
                let _ = this.update(cx, |this, cx| this.run_monitor(context, request, cx));
                return;
            }
            let execution_id = context.ticket.execution_id.clone();
            let response = match family {
                RunFamily::Redis => {
                    // `skipRedisSafetyCheck: blockDangerousRedisCommands === false` (`USE:407`); the ranges
                    // are `executableStatementRanges(sql, "redis")` (`QS:5866`).
                    // Only the user's own run may skip it: a refresh, sort or resume sends the same text
                    // with the backend check on (`useDataGridActions.ts:303-363` never sets the flag).
                    let skip_safety = !silent && cx.update(|cx| !shield_on(cx));
                    let ranges: Vec<Option<std::ops::Range<usize>>> =
                        rules::statement_ranges(&request.sql, Some(DatabaseType::Redis))
                            .into_iter()
                            .map(|range| Some(range.from..range.to))
                            .collect();
                    executor.execute_redis(&execution_id, &request, skip_safety, &ranges).await
                }
                RunFamily::Sql | RunFamily::Other => executor.execute(execution_id, request, progress).await,
            };
            let leaked = response.txn_session.clone().filter(|_| response.dispatched);
            let invalidated = response.redis_invalidated_dbs.clone();
            let connection_id = context.target.connection_id.clone();
            if this.update(cx, |this, cx| this.finish_run(context, response, cx)).is_err() {
                // The writes happened anyway: the cached keys and the sidebar counts follow them (`QS:5927-5929`).
                if !invalidated.is_empty() {
                    cx.update(|cx| super::redis_effects::after_mutating_batch(&connection_id, &invalidated, cx));
                }
                // The tab is gone: nobody will commit what this run began.
                if let Some(session) = leaked {
                    if let Err(error) = executor.rollback(&session).await {
                        eprintln!("DBX_GPUI orphan-transaction-rollback-error {error}");
                    }
                }
            }
        })
    }

    /// `doExecute` up to the dispatch: the output view, the results' `begin`, the request, and the
    /// task that feeds progress events to the results.
    fn begin_run(
        &mut self,
        sql: String,
        family: RunFamily,
        options: RunOptions,
        guarded: &QueryTarget,
        cx: &mut Context<Self>,
    ) -> Option<(RunContext, ExecuteRequest, Box<dyn Fn(QueryBatchProgress) + Send>)> {
        // A second Run during the guard dialogs must not start another execution.
        if self.is_executing(cx) {
            return None;
        }
        // The target moved while a guard dialog was open: what was confirmed is not what would run.
        if self.closed || self.target != *guarded {
            return None;
        }
        let connection = self.connection.clone();
        let db_type = connection.as_ref().and_then(effective_type);
        let effective =
            connection.as_ref().map(|config| effective_database_type(config).to_string()).unwrap_or_default();
        let settings = RunSettings::read(&self.target.connection_id, cx);
        let statements = rules::statement_ranges(&sql, db_type);
        let statement_count = statements.len();
        let view = if statement_count > 1 { settings.multi_view } else { OutputView::Result };
        let continue_on_error = options.continue_on_error.unwrap_or(settings.continue_on_error);
        let mut resume = options.resume.clone();
        let batch = match &mut resume {
            Some(resume) => {
                resume.batch.continue_on_error = continue_on_error;
                None
            }
            // A Redis run has no batch bookkeeping (`QS:5817-5931`, R9).
            None if family == RunFamily::Redis => None,
            None => batch_for(&statements, &effective, options.source_offset, continue_on_error),
        };
        // `batch.submittedSql` / `batch.sourceOffset` for a later recovery; a resume keeps the
        // original's (`prepareBatchSqlRecovery` copies them).
        if batch.is_some() && resume.is_none() {
            self.batch_source =
                Some(BatchSource { sql: sql.clone(), source_offset: options.source_offset.unwrap_or(0) });
        }
        let open_in_new_result = options.open_in_new_result;
        let refresh = options.refresh;
        let resuming = resume.is_some();
        // A new Run drops the database sort; the sort and Refresh runs keep it.
        if !refresh && !resuming {
            self.db_sort = None;
        }
        let ticket = self.model.update(cx, |model, cx| {
            // The view switch is `useSqlExecution`'s; a refresh calls `executeTabSql` directly.
            if !refresh && !resuming {
                model.set_view(view, cx);
            }
            model.update_results(cx, |results| match resume {
                Some(resume) => results.begin_resume(&sql, resume.batch, resume.previous, resume.start),
                None if refresh => results.begin_refresh(&sql, batch),
                None => results.begin(&sql, open_in_new_result, batch),
            })
        });
        self.execution = Some(Running { ticket: ticket.clone() });
        // A page still in flight belongs to the result this run replaces: its answer is dropped.
        self.supersede_paging(cx);

        let (tx, mut rx) = futures::channel::mpsc::unbounded::<QueryBatchProgress>();
        let progress_ticket = ticket.clone();
        self._progress_task = cx.spawn(async move |this, cx| {
            while let Some(progress) = rx.next().await {
                let applied = this.update(cx, |this, cx| this.apply_progress(&progress_ticket, &progress, cx));
                if applied.is_err() {
                    break;
                }
            }
        });
        let progress: Box<dyn Fn(QueryBatchProgress) + Send> = Box::new(move |event| {
            let _ = tx.unbounded_send(event);
        });

        let (page_limit, _offset) = options.pagination.unwrap_or((settings.page_size, 0));
        let txn = if self.run_state.auto_commit {
            TxnMode::Auto
        } else {
            TxnMode::Manual { session: self.run_state.txn_session.clone() }
        };
        let request = ExecuteRequest {
            tab_id: self.tab_id.clone(),
            target: self.target.clone(),
            sql: sql.clone(),
            source_offset: options.source_offset,
            page_limit,
            page_offset: 0,
            max_rows: settings.max_rows,
            global_timeout_secs: settings.global_timeout_secs,
            timeout_inherit: settings.timeout_inherit,
            continue_on_error,
            txn,
        };
        let context = RunContext {
            ticket,
            sql,
            started: Instant::now(),
            target: self.target.clone(),
            connection,
            effective,
            statement_count,
            refresh,
            resume: resuming,
            result_base_sql: options.result_base_sql.clone(),
        };
        Some((context, request, progress))
    }

    /// `query-batch-progress` -> `applyBatchSqlProgress`.
    fn apply_progress(&mut self, ticket: &ExecutionTicket, progress: &QueryBatchProgress, cx: &mut Context<Self>) {
        let t = translator(cx.try_global::<I18n>().cloned());
        self.model.update(cx, |model, cx| model.update_results(cx, |results| results.progress(ticket, progress, &t)));
    }

    /// Applies the executor's response: the results, the output view, the history row, the
    /// metadata refresh and the tab's transaction fields.
    fn finish_run(&mut self, context: RunContext, mut resp: ExecuteResponse, cx: &mut Context<Self>) {
        let t = translator(cx.try_global::<I18n>().cloned());
        let ticket = context.ticket.clone();
        if self.execution.as_ref().is_some_and(|running| running.ticket == ticket) {
            self.execution = None;
        }

        // The tab's transaction fields (`queryStore.ts:6523-6577`, `:6838-6860`), only from the
        // answer the tab still waits for, on the target it still has (Vue gates every write on
        // `executionId`). Any other answer must not overwrite a newer run's state; a transaction it
        // began belongs to no one and is rolled back.
        let current = self.model.read(cx).results().execution_id() == Some(ticket.execution_id.as_str());
        let adoptable = current && !self.closed && context.target == self.target;
        if resp.dispatched && !adoptable {
            if let Some(session) = resp.txn_session.clone() {
                if self.run_state.txn_session.as_deref() != Some(session.as_str()) {
                    self.end_session(session, false, cx);
                }
            }
        }
        if resp.dispatched && adoptable {
            let (session, rolled_back, forced) =
                (resp.txn_session.clone(), resp.txn_auto_rolled_back, resp.forced_auto_commit);
            self.update_run_state(
                |state| {
                    if forced {
                        state.auto_commit = true;
                    }
                    state.txn_session = session;
                    if rolled_back {
                        state.txn_auto_rolled_back = true;
                    }
                },
                cx,
            );
        }

        if context.effective == "redis" {
            translate_redis_errors(&mut resp, &t);
        }
        let outcome = self.outcome_of(&mut resp, &context.target, &t, cx);
        let first_error = first_error(&outcome, &t);
        let page = resp.page.clone();
        let exact_total = resp.exact_total;
        let page_limited = resp.dispatched && page.page_limit.is_some();
        let produced = self.model.update(cx, |model, cx| {
            model.update_results(cx, |results| {
                if let Some(base) = &context.result_base_sql {
                    // `options.resultBaseSql` wins over the paging plan's (a sorted wrapper's base is
                    // the statement it was sorted from).
                    results.set_result_base_sql(&ticket, base.clone());
                } else if page.page_sql.is_some() {
                    results.set_result_base_sql(&ticket, page.base_sql.clone());
                }
                let produced = results.finish(&ticket, outcome, &t);
                // A Redis batch shows its first result that is not an error (`QS:5893-5894`); the SQL
                // rule of `Displayed::from_sets` puts the first error forward.
                if produced && context.effective == "redis" && !context.refresh {
                    if let Some(displayed) = results.displayed_mut().filter(|displayed| displayed.sets.len() > 1) {
                        let errors: Vec<bool> = displayed.sets.iter().map(|set| set.is_error).collect();
                        displayed.active = crate::redis::query_run::first_non_error_index(&errors);
                    }
                }
                if produced && page_limited {
                    if let Some(displayed) = results.displayed_mut() {
                        displayed.page_limit = page.display_page_limit;
                        displayed.page_offset = page.page_offset;
                        displayed.count_sql = page.count_sql.clone();
                        displayed.total_rows = exact_total;
                    }
                }
                produced
            })
        });
        // The writes ran whether or not their answer is shown (`QS:5879-5881`, `:5927-5929`).
        if !resp.redis_invalidated_dbs.is_empty() {
            super::redis_effects::after_mutating_batch(&context.target.connection_id, &resp.redis_invalidated_dbs, cx);
        }
        if !produced {
            return;
        }
        // QE's `executionError` / `executionErrorSql`: the error mark of the SQL just run (Task 7c).
        let execution_error = first_error.clone().map(|message| (message, context.sql.clone()));
        self.editor.update(cx, |editor, cx| editor.set_execution_error(execution_error, cx));
        // A resume is `executeTabSql` alone: no output view switch, no history row.
        if !context.resume {
            self.apply_output_view(&context, cx);
        }

        // `historyStore.add` (`useSqlExecution.ts:430-444`); a grid refresh never reaches it.
        if !context.refresh && !context.resume {
            let connection_name = context.connection.as_ref().map(|config| config.name.clone()).unwrap_or_default();
            let mut entry = super::executor::history_entry(
                &context.target,
                &connection_name,
                &context.sql,
                context.started.elapsed().as_millis(),
                first_error.clone(),
                resp.displayed_affected_rows,
            );
            // `database: tab.database` is read after the run, so after a `SELECT n` (`useSqlExecution.ts:435`).
            if let Some(database) = &resp.final_database {
                entry.database = database.clone();
            }
            let executor = self.executor.clone();
            let (connection_id, database) = (entry.connection_id.clone(), entry.database.clone());
            cx.spawn(async move |_, cx| {
                executor.save_history(entry).await;
                // `historyStore.add`: an open History panel reloads (`panels::history`).
                cx.update(|cx| {
                    crate::panels::history::notify_saved_for(&connection_id, &connection_name, &database, cx)
                });
            })
            .detach();
        }

        self.apply_run_effects(&context, &resp, cx);
        if first_error.is_none() {
            self.auto_count_total(exact_total.is_some(), cx);
            if resp.refresh != MetadataRefresh::None {
                cx.emit(QuerySurfaceEvent::MetadataChanged(resp.refresh.clone(), context.target.clone()));
            }
            // A successful `USE db` moves the tab to that database (`queryStore.ts:6635`).
            // Its transaction is rolled back and its client sessions closed, but the result stays.
            if context.effective == "sqlserver" {
                if let Some(database) = resp.sources.sql_server_use_database.clone() {
                    if self.target.database != database {
                        let mut target = self.target.clone();
                        target.database = database;
                        target.schema = None;
                        self.move_to(target, false, cx);
                    }
                }
            }
        }
    }

    /// What an answer leaves on the tab, for every family (`QS:5920-5922`): a database the run moved to
    /// (a Redis `SELECT n`, later a Mongo `use`) becomes the tab's, and the shown result stays. The completion
    /// and count refresh of a mutating Redis batch run earlier, before the shown-result gate.
    fn apply_run_effects(&mut self, context: &RunContext, resp: &ExecuteResponse, cx: &mut Context<Self>) {
        if let Some(database) = &resp.final_database {
            if !self.closed && context.target == self.target && self.target.database != *database {
                let mut target = self.target.clone();
                target.database = database.clone();
                self.move_to(target, false, cx);
            }
        }
    }

    // ---- paging ----

    /// Another page of one result set (`paginate` of `executeTabSql`, `DataGrid.vue` `emit("paginate")`):
    /// re-runs the set's statement through the planner with `LIMIT`/`OFFSET`, then swaps the set's rows
    /// for the page. The old page is freed by the swap (the last `Arc` of a result frees its rows, see
    /// `CompactRows::drop`), the grid is rebuilt over the new rows, so it is at the top. The statement
    /// runs on the target the result came from, in the tab's transaction when it has one. Nothing
    /// happens while the tab executes, while another page is on its way, or for a set without a pager.
    /// The task completes when the page has been applied; dropping it does not stop the query.
    pub fn paginate(&mut self, request: PageRequest, cx: &mut Context<Self>) -> Task<()> {
        if self.closed || self.paging.is_some() || self.is_executing(cx) {
            return Task::ready(());
        }
        let Some((page, expected)) = self
            .model
            .read(cx)
            .results()
            .displayed()
            .and_then(|displayed| displayed.sets.get(request.index))
            // A `Weak` keeps the allocation, so its address cannot be reused by a newer result.
            .and_then(|set| Some((set.page.clone()?, Arc::downgrade(&set.result))))
        else {
            return Task::ready(());
        };
        let request = PageRequest { limit: request.limit.max(1), ..request };
        let settings = RunSettings::read(&page.target.connection_id, cx);
        let txn = if self.run_state.auto_commit {
            TxnMode::Auto
        } else {
            TxnMode::Manual { session: self.run_state.txn_session.clone() }
        };
        let req = ExecuteRequest {
            tab_id: self.tab_id.clone(),
            target: page.target.clone(),
            sql: page.statement.clone(),
            source_offset: None,
            page_limit: request.limit,
            page_offset: request.offset,
            max_rows: settings.max_rows,
            global_timeout_secs: settings.global_timeout_secs,
            timeout_inherit: settings.timeout_inherit,
            continue_on_error: false,
            txn,
        };
        let seq = self.next_page_seq;
        self.next_page_seq += 1;
        self.paging = Some(seq);
        self.model.update(cx, |model, cx| model.set_paging(true, cx));
        let executor = self.executor.clone();
        cx.spawn(async move |this, cx| {
            let response = executor.execute(Executor::execution_id(), req, |_| {}).await;
            let leaked = response.txn_session.clone().filter(|_| response.dispatched);
            if this.update(cx, |this, cx| this.finish_page(seq, request, expected, page, response, cx)).is_err() {
                // The tab is gone: nobody will commit what this page began.
                if let Some(session) = leaked {
                    if let Err(error) = executor.rollback(&session).await {
                        eprintln!("DBX_GPUI orphan-transaction-rollback-error {error}");
                    }
                }
            }
        })
    }

    /// The grid toolbar's Refresh, Mod+R, the context-menu Refresh and the auto-refresh tick (all
    /// `onToolbarRefresh`, `DataGrid.vue:4102-4114` -> `onReloadData`, `useDataGridActions.ts:209`).
    /// In a query tab the offset and limit the grid emits are ignored:
    /// - a group of several results re-runs the whole group SQL (`resultBaseSql || lastExecutedSql`)
    ///   and keeps the active set (`:317-332`, `preserveActiveResultIndex`);
    /// - one result re-runs its statement (`resultSqlForGrid`: `sourceStatement || resultBaseSql ||
    ///   lastExecutedSql`, `:355-364`) without `pagination`, so it starts again at offset 0 with
    ///   the `pageSize` setting (`QS:6402`) and drops the total (no
    ///   `preserveTotalRowCountDuringExecution`, `QS:5729-5731`).
    ///
    /// Both run on the tab's target: `activeQueryTargetOptions` is empty unless a multi-database
    /// run is shown (`QS:1274-1279`; multi-database execution is P3). The displayed result stays
    /// until the answer replaces it in place, so the grid keeps its state (`DG:4085-4100`).
    /// Nothing happens while the tab executes.
    pub fn reload(&mut self, cx: &mut Context<Self>) -> Task<()> {
        let (sql, sort) = {
            let results = self.model.read(cx).results();
            let Some(displayed) = results.displayed() else { return Task::ready(()) };
            let sort = self.sort_of(displayed.revision, displayed.sets.len());
            let base = Some(displayed.base_sql.clone()).filter(|sql| !sql.trim().is_empty());
            let last = results.last_executed_sql().map(str::to_owned);
            let sql = if displayed.sets.len() > 1 {
                base.or(last)
            } else {
                let source = displayed.active_set().and_then(|set| set.source_statement.clone());
                source.filter(|sql| !sql.trim().is_empty()).or(base).or(last)
            };
            (sql, sort)
        };
        // A database-sorted result is re-run sorted, and stays published under its own base SQL.
        let (sql, result_base_sql) = match sort {
            Some(sort) => (Some(sort.sorted_sql), Some(sort.base_sql)),
            None => (sql, None),
        };
        match sql {
            Some(sql) if !sql.trim().is_empty() => {
                self.run_sql(sql, RunOptions { refresh: true, result_base_sql, ..RunOptions::default() }, cx)
            }
            _ => Task::ready(()),
        }
    }

    /// The database sort that belongs to the displayed result (same revision, a single set).
    fn sort_of(&self, revision: u64, sets: usize) -> Option<DatabaseSort> {
        self.db_sort.clone().filter(|sort| sort.revision == revision && sets == 1)
    }

    /// Sort Database Ascending / Descending / Clear Sort on a query result (`onSort` with mode
    /// `database`, `useDataGridActions.ts:394-`, query branch `:503-519`). The statement is the
    /// result's base SQL (`queryResultBaseSql`); the sorted wrapper comes from dbx-core
    /// (`build_sorted_query_sql`, Tauri `query.rs:441`). Like Refresh it calls `executeTabSql`
    /// directly (no guard dialog, no history row) and keeps the result's identity, so the grid keeps
    /// its state. A failure to build the SQL toasts `grid.sortUnsupported` and leaves the rows.
    ///
    /// Not ported: MongoDB (`applyMongoFindSort`), results with hidden columns, and a group of
    /// several results (`replaceActiveResultInGroup`); those toast `grid.sortUnsupported`.
    pub fn sort_database(
        &mut self,
        column: String,
        column_index: usize,
        direction: Option<crate::grid::SortDir>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        if self.closed || self.is_executing(cx) {
            return Task::ready(());
        }
        let (revision, sets, base, page_limit, result_columns) = {
            let results = self.model.read(cx).results();
            let Some(displayed) = results.displayed() else { return Task::ready(()) };
            let source = displayed.active_set().and_then(|set| set.source_statement.clone());
            let base = self
                .sort_of(displayed.revision, displayed.sets.len())
                .map(|sort| sort.base_sql)
                .or_else(|| source.filter(|sql| !sql.trim().is_empty()))
                .or_else(|| Some(displayed.base_sql.clone()).filter(|sql| !sql.trim().is_empty()))
                .or_else(|| results.last_executed_sql().map(str::to_owned));
            let columns = displayed.active_set().map(|set| set.result.columns.clone()).unwrap_or_default();
            (displayed.revision, displayed.sets.len(), base, displayed.page_limit, columns)
        };
        let Some(base) = base.filter(|sql| !sql.trim().is_empty()) else { return Task::ready(()) };
        // `resultSortPagination`: the same page size, from the first row.
        let pagination = page_limit.filter(|limit| *limit > 0).map(|limit| (limit, 0));
        let unsupported = |cx: &mut Context<Self>| {
            Toast::show(t(cx, "grid.sortUnsupported"), Duration::from_millis(5_000), cx);
            Task::ready(())
        };
        let Some(direction) = direction else {
            self.db_sort = None;
            let options =
                RunOptions { refresh: true, pagination, result_base_sql: Some(base.clone()), ..Default::default() };
            return self.run_sql(base, options, cx);
        };
        if sets != 1 {
            return unsupported(cx);
        }
        let database_type = self.connection.as_ref().and_then(effective_type);
        if database_type == Some(dbx_core::models::connection::DatabaseType::MongoDb) {
            return unsupported(cx);
        }
        let sorted = build_sorted_sql(&base, database_type, result_columns, column_index, column, direction);
        let Some(sorted) = sorted else { return unsupported(cx) };
        self.db_sort = Some(DatabaseSort { revision, base_sql: base.clone(), sorted_sql: sorted.clone() });
        let options = RunOptions { refresh: true, pagination, result_base_sql: Some(base), ..Default::default() };
        self.run_sql(sorted, options, cx)
    }

    /// What a count of the displayed result needs: its target, its `count_sql` and its rows (to
    /// recognise it later). Only a single paged result has a `resultCountSql` (`QS:6702`).
    fn count_target(&self, cx: &App) -> Option<(QueryTarget, String, Weak<CompactResult>)> {
        let displayed = self.model.read(cx).results().displayed()?;
        if displayed.sets.len() != 1 {
            return None;
        }
        let set = &displayed.sets[0];
        let page = set.page.as_ref()?;
        Some((page.target.clone(), displayed.count_sql.clone()?, Arc::downgrade(&set.result)))
    }

    /// The tab's open manual transaction (`tab.autoCommit === false && tab.txnSessionId`).
    fn count_transaction(&self) -> Option<String> {
        (!self.run_state.auto_commit).then(|| self.run_state.txn_session.clone()).flatten()
    }

    /// `countTabResultRows` (`queryStore.ts:5560-5593`), the grid footer's `countTotalRows`: the
    /// displayed result's `count_sql` on the runtime ([`Executor::count`]), inside the tab's manual
    /// transaction when one is open. `Ok(None)` without a count SQL, or once the tab is closed.
    /// The grid drops an answer that arrives after its result changed (its own generation).
    pub fn count_total_rows(&mut self, cx: &mut Context<Self>) -> Task<Result<Option<u64>, String>> {
        if self.closed {
            return Task::ready(Ok(None));
        }
        let Some((target, sql, _)) = self.count_target(cx) else { return Task::ready(Ok(None)) };
        let settings = RunSettings::read(&target.connection_id, cx);
        let (executor, tab_id, txn) = (self.executor.clone(), self.tab_id.clone(), self.count_transaction());
        cx.spawn(async move |this, cx| {
            let answer = executor
                .count(&target, &sql, &tab_id, txn.as_deref(), settings.global_timeout_secs, settings.timeout_inherit)
                .await;
            match this.read_with(cx, |this, _| this.closed) {
                Ok(false) => answer,
                _ => Ok(None),
            }
        })
    }

    /// `countQueryTotalRowsInBackground` (`QS:5467-5558`, started at `QS:6742-6782`): with
    /// `autoCalculateTotalRows` on, a page whose total the answer did not prove (`resolved`: a
    /// short page or an exact bound) is counted in the background, also when a previous total is
    /// still shown (a page keeps it until the count lands, `QS:6705-6707, 6741-6751`). The answer
    /// lands only on the result it counted; a failure leaves the total unknown (Vue only logs it).
    fn auto_count_total(&mut self, resolved: bool, cx: &mut Context<Self>) {
        if self.closed || resolved || !crate::grid::current_grid_settings(cx).auto_count_total {
            return;
        }
        let Some((target, sql, expected)) = self.count_target(cx) else { return };
        let needed = self
            .model
            .read(cx)
            .results()
            .displayed()
            .is_some_and(|displayed| displayed.sets.first().is_some_and(|set| set.result.rows.len() > 0));
        if !needed {
            return;
        }
        let begun =
            self.model.update(cx, |model, cx| model.update_results(cx, |results| results.begin_auto_total(&expected)));
        if !begun {
            return;
        }
        let settings = RunSettings::read(&target.connection_id, cx);
        let (executor, tab_id, txn) = (self.executor.clone(), self.tab_id.clone(), self.count_transaction());
        cx.spawn(async move |this, cx| {
            let answer = executor
                .count(&target, &sql, &tab_id, txn.as_deref(), settings.global_timeout_secs, settings.timeout_inherit)
                .await;
            let total = answer.ok().flatten().map(|total| total as usize);
            let _ = this.update(cx, |this, cx| {
                this.model.update(cx, |model, cx| {
                    model.update_results(cx, |results| results.finish_auto_total(&expected, total))
                })
            });
        })
        .detach();
    }

    /// A run starts: a page in flight belongs to the result it replaces, its answer is dropped.
    fn supersede_paging(&mut self, cx: &mut Context<Self>) {
        if self.paging.take().is_some() {
            self.model.update(cx, |model, cx| model.set_paging(false, cx));
        }
    }

    /// Applies the answer of [`Self::paginate`]: the transaction fields as `finish_run` does, then
    /// the page into the set, or a toast with the error.
    fn finish_page(
        &mut self,
        seq: u64,
        request: PageRequest,
        expected: Weak<CompactResult>,
        page: SetPage,
        mut resp: ExecuteResponse,
        cx: &mut Context<Self>,
    ) {
        let current = self.paging == Some(seq);
        let adoptable = current && !self.closed && page.target == self.target;
        if resp.dispatched && !adoptable {
            if let Some(session) = resp.txn_session.clone() {
                if self.run_state.txn_session.as_deref() != Some(session.as_str()) {
                    self.end_session(session, false, cx);
                }
            }
        }
        if resp.dispatched && adoptable {
            let (session, rolled_back, forced) =
                (resp.txn_session.clone(), resp.txn_auto_rolled_back, resp.forced_auto_commit);
            self.update_run_state(
                |state| {
                    if forced {
                        state.auto_commit = true;
                    }
                    state.txn_session = session;
                    if rolled_back {
                        state.txn_auto_rolled_back = true;
                    }
                },
                cx,
            );
        }
        if !current {
            return;
        }
        self.paging = None;
        self.model.update(cx, |model, cx| model.set_paging(false, cx));

        let t = translator(cx.try_global::<I18n>().cloned());
        let offset = resp.page.page_offset.unwrap_or(request.offset);
        let exact_total = resp.exact_total;
        let failure = match std::mem::replace(&mut resp.outcome, Ok(Vec::new())) {
            Ok(mut results) if results.len() == 1 && !results[0].execution_error => {
                let item = results.remove(0);
                let new_page = SetPage {
                    statement: page.statement,
                    target: page.target,
                    offset,
                    limit: request.limit,
                    total: exact_total,
                };
                // False when the set was replaced meanwhile: the page is dropped, which frees it
                // (`CompactRows::drop` gives the pages back, `memory::release_after_free_in_background`).
                // The total shown stays while the automatic count runs over the new page (A5).
                let keep_total = exact_total.is_none()
                    && item.result.rows.len() > 0
                    && crate::grid::current_grid_settings(cx).auto_count_total
                    && self.count_target(cx).is_some();
                let replaced = self.model.update(cx, |model, cx| {
                    model.update_results(cx, |results| {
                        results.replace_page_with(request.index, &expected, item.result, new_page, keep_total)
                    })
                });
                // A page is a run of `executeTabSql` too: its total is counted again (`QS:6763`).
                if replaced {
                    self.auto_count_total(exact_total.is_some(), cx);
                }
                None
            }
            Ok(results) => Some(match results.into_iter().find(|item| item.execution_error) {
                Some(item) => {
                    let mut set = ResultSet::from_shared(item.result);
                    set.error = item.error;
                    error_set_text(&set, &t)
                }
                None => t("grid.queryError", &[]),
            }),
            Err(error) => Some(translate_any_backend_error(&t, &error, None)),
        };
        if let Some(message) = failure {
            Toast::show(message.into(), PAGE_ERROR_TOAST, cx);
        }
    }

    /// The outcome `QueryResults::finish` takes: the result sets with their sources, or the error
    /// set of the failure (`toErrorResult`).
    fn outcome_of(
        &mut self,
        resp: &mut ExecuteResponse,
        target: &QueryTarget,
        t: &dyn Fn(&str, &[(&str, &str)]) -> String,
        cx: &mut Context<Self>,
    ) -> Outcome {
        let outcome = std::mem::replace(&mut resp.outcome, Ok(Vec::new()));
        if resp.missing_database {
            self.signal_database_required(cx);
            return Outcome::Undispatched(ResultSet::error_result(&t("editor.selectDatabaseRequired", &[]), None));
        }
        match outcome {
            Ok(results) => Outcome::Results(result_sets(results, &resp.sources, &resp.page, resp.exact_total, target)),
            Err(error) => {
                let structured = match &error {
                    BackendErrorOrString::Structured(error) => Some(error.clone()),
                    BackendErrorOrString::Plain(_) => None,
                };
                let message = match resp.frontend_timeout_secs {
                    Some(seconds) => t("editor.queryTimeoutError", &[("seconds", &seconds.to_string())]),
                    None => translate_any_backend_error(t, &error, None),
                };
                let set = ResultSet::error_result(&message, structured);
                if resp.dispatched {
                    Outcome::Error(set)
                } else {
                    Outcome::Undispatched(set)
                }
            }
        }
    }

    /// The output view after a run (`doExecute`, `useSqlExecution.ts:416-431`).
    fn apply_output_view(&mut self, context: &RunContext, cx: &mut Context<Self>) {
        let sqlserver = context.effective == "sqlserver";
        let statement_count = context.statement_count;
        self.model.update(cx, |model, cx| {
            let displayed = model.results().displayed();
            let has_message = displayed.is_some_and(|displayed| displayed.sets.iter().any(|set| set.server_message));
            let active_message =
                displayed.and_then(|displayed| displayed.active_set()).is_some_and(|set| set.server_message);
            if sqlserver && has_message {
                model.update_results(cx, |results| results.focus_sqlserver_data_result());
                model.set_view(OutputView::Result, cx);
            } else if sqlserver && active_message {
                model.set_view(OutputView::Result, cx);
            } else {
                let displayed = model.results().displayed();
                let no_columns = displayed
                    .and_then(|displayed| displayed.active_set())
                    .filter(|set| !set.has_columns())
                    .map(|set| default_view_for_result(&set.result));
                let none_tabular =
                    displayed.is_some_and(|displayed| !displayed.sets.iter().any(ResultSet::has_columns));
                if let (Some(default_view), true) = (no_columns, none_tabular) {
                    model.set_view(if statement_count == 1 { default_view } else { OutputView::Summary }, cx);
                }
            }
        });
    }

    // ---- cancelling ----

    /// Stop (`cancelActiveExecution`, `SE:638-648` -> `cancelTabExecution`, `QS:7293`): marks the
    /// execution cancelling, asks the backend, and settles on its answer. A result that arrives
    /// after a successful cancel is shown; only a `false` answer ends the execution here.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        // A live MONITOR stream takes Stop before the executor does (`QS:7299-7305`).
        if self.stop_monitor(cx) {
            return;
        }
        // `cancelActiveExecution` (`SE:638-648`): an execution first, else an explain.
        if !self.is_executing(cx) && self.is_explaining(cx) {
            self.cancel_explain(cx);
            return;
        }
        let Some(running) = self.execution.clone() else { return };
        let id = running.ticket.execution_id.clone();
        let accepted =
            self.model.update(cx, |model, cx| model.update_results(cx, |results| results.cancel_requested(&id)));
        if !accepted {
            return;
        }
        let executor = self.executor.clone();
        self._cancel_task = cx.spawn(async move |this, cx| {
            let answer = executor.cancel(&id).await;
            let acknowledged = matches!(answer, Ok(true));
            let applied = this.update(cx, |this, cx| this.cancel_answered(&id, answer, cx));
            if applied.is_err() || !acknowledged {
                return;
            }
            // `clearAcknowledgedCancelIfStillRunning`.
            cx.background_executor().timer(CANCEL_ACK_SETTLE).await;
            let _ = this.update(cx, |this, cx| {
                let t = translator(cx.try_global::<I18n>().cloned());
                this.model.update(cx, |model, cx| model.update_results(cx, |results| results.settle_cancel(&id, &t)));
                if this.execution.as_ref().is_some_and(|running| running.ticket.execution_id == id) {
                    this.execution = None;
                }
            });
        });
    }

    fn cancel_answered(&mut self, id: &str, answer: Result<bool, String>, cx: &mut Context<Self>) {
        let t = translator(cx.try_global::<I18n>().cloned());
        let outcome = match answer {
            Ok(true) => CancelOutcome::Acknowledged,
            Ok(false) => CancelOutcome::Declined,
            Err(message) => {
                CancelOutcome::Failed(ResultSet::error_result(&translate_backend_error(&t, &message), None))
            }
        };
        let ends = !matches!(outcome, CancelOutcome::Acknowledged);
        self.model.update(cx, |model, cx| model.update_results(cx, |results| results.cancel_resolved(id, outcome)));
        if ends && self.execution.as_ref().is_some_and(|running| running.ticket.execution_id == id) {
            self.execution = None;
        }
    }

    // ---- explain ----

    /// The single write path of the tab's explain state (R14): the model's `ExplainState` is
    /// canonical, `TabRunState.explaining` (the toolbar, the tab activity, the spinner) follows it in
    /// the same update, and `ExecutionStateChanged` is emitted when the flag flips. The result pane
    /// feeds its viewer from the model's own notification.
    fn update_explain(&mut self, f: impl FnOnce(&mut ExplainState), cx: &mut Context<Self>) {
        self.model.update(cx, |model, cx| model.update_explain(f, cx));
        self.sync_explaining(cx);
    }

    /// Mirrors `ExplainState.explaining` into the run state and the toolbar. The one place that
    /// does, called by [`Self::update_explain`] and by the model observer.
    fn sync_explaining(&mut self, cx: &mut Context<Self>) {
        let explaining = self.model.read(cx).explain().explaining;
        if explaining == self.run_state.explaining {
            return;
        }
        self.update_run_state(|state| state.explaining = explaining, cx);
        cx.emit(QuerySurfaceEvent::ExecutionStateChanged);
    }

    /// `tryExplain(undefined)` (`SE:683-699`): the SQL the Run button would resolve
    /// (`resolveExecutableSql`, `APP:762-770`, through `rules::resolve_execution`), the `@set`
    /// expansion, the parameter dialog when it has placeholders, then [`Self::start_explain`]. There
    /// is no `requiresDatabaseSelection` (R4): explain does not signal a missing database.
    ///
    /// Vue's `executableSql` (`resolveExecutableSqlWithBackend`) returns the trimmed selection, else
    /// `findStatementAtCursor` in `current` mode (blank when none) and the whole document in `all`
    /// mode. `resolve_execution` is the Run resolution (`requestExecuteFromView`): it agrees on the
    /// selection and on `current`, but in `all` mode it picks the "all" candidate, which for a
    /// database without statement targets is the whole document as well. `execute_all_on_blank_line`
    /// is passed as `false`: explain never reads that setting (parity-gaps ruling).
    pub fn explain(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.is_executing(cx) || self.is_explaining(cx) {
            return;
        }
        let mode = if editor_settings(cx).execute_mode() == "all" { ExecuteMode::All } else { ExecuteMode::Current };
        let db_type = self.connection.as_ref().and_then(effective_type);
        let (text, selection, cursor) = {
            let editor = self.editor.read(cx);
            (editor.text(cx), editor.selection(cx), editor.cursor(cx))
        };
        // `NoStatementAtCursor` and `Empty` both leave Vue's `executableSql` blank: `SE:689-691`
        // toasts `explain.emptySql`, never Run's `editor.noExecutableStatementAtCursor`.
        let sql = match rules::resolve_execution(&text, selection, cursor, mode, false, db_type) {
            rules::Resolution::Run { sql, .. } => sql,
            rules::Resolution::NoStatementAtCursor | rules::Resolution::Empty => String::new(),
        };
        if rules::js_trim(&sql).is_empty() {
            Toast::show(t(cx, "explain.emptySql"), EXPLAIN_EMPTY_TOAST, cx);
            return;
        }
        self.param_generation += 1;
        let generation = self.param_generation;
        let connection = self.connection.clone();
        let settings = SubstitutionSettings::read(cx);
        cx.spawn(async move |this, cx| {
            let prepared = cx
                .background_executor()
                .spawn(async move {
                    // A string-like source: the SQL is its own declaration context, no source offset.
                    let input = ExecutionInput { resolved: &sql, declaration_sql: None, selection_offset: None };
                    prepare_execution(input, connection.as_ref(), &settings)
                })
                .await;
            let ready = this.update(cx, |this, cx| {
                if this.param_generation != generation || this.is_executing(cx) || this.is_explaining(cx) {
                    return false;
                }
                // A blank SQL after the `@set` expansion (`SE:689-691`).
                if rules::js_trim(&prepared.sql).is_empty() {
                    Toast::show(t(cx, "explain.emptySql"), EXPLAIN_EMPTY_TOAST, cx);
                    return false;
                }
                true
            });
            if !matches!(ready, Ok(true)) {
                return;
            }
            let sql = match prepared.dialog {
                Some(request) => match ask_parameters(request, cx).await {
                    Some(sql) => sql,
                    // Cancel sends nothing.
                    None => return,
                },
                None => prepared.sql,
            };
            let _ = this.update(cx, |this, cx| {
                if this.param_generation == generation && !this.is_executing(cx) {
                    this.start_explain(sql, cx);
                }
            });
        })
        .detach();
    }

    /// `runExplain` (`SE:660-681`) for a resolved SQL: the view becomes `Explain`, the state
    /// `begin`s (synchronously, so a cancel that lands before the run starts is not lost and the
    /// spinner shows at once), then `run_explain` runs detached: it closes its own sessions even
    /// when the tab is gone.
    fn start_explain(&mut self, sql: String, cx: &mut Context<Self>) {
        if rules::js_trim(&sql).is_empty() {
            Toast::show(t(cx, "explain.emptySql"), EXPLAIN_EMPTY_TOAST, cx);
            return;
        }
        self.model.update(cx, |model, cx| model.set_view(OutputView::Explain, cx));
        let execution_id = uuid::Uuid::new_v4().to_string();
        let (begin_id, begin_sql) = (execution_id.clone(), sql.clone());
        self.update_explain(move |state| state.begin(begin_id, &begin_sql), cx);

        let settings = editor_settings(cx);
        let global_timeout = global_timeouts(&settings).query_secs;
        let inherit = inheritance_for(&self.target.connection_id, &settings).query;
        let timeout_secs = self
            .connection
            .as_ref()
            .map_or(0, |config| rules::query_timeout_secs_with_inherit(config, inherit, global_timeout));
        let db_type =
            self.connection.as_ref().map(|config| effective_database_type(config).to_string()).unwrap_or_default();
        let request = ExplainRequest {
            tab_id: self.tab_id.clone(),
            target: self.target.clone(),
            db_type,
            sql,
            mode: explain_mode(cx),
            timeout_secs,
            execution_id,
        };
        let backend = self.explain_backend.clone();
        // MySQL and Oracle store `formatError(e)` (QS:7026, :7109, :7147): their toast is the translated
        // text the viewer shows. PostgreSQL and SQL Server store the raw `String(e.message)`.
        let translated = matches!(request.db_type.as_str(), "mysql" | "oracle");
        cx.spawn(async move |this, cx| {
            let mut sink = SurfaceSink { surface: this.clone(), cx: cx.clone() };
            let outcome = run_explain(request, backend, &mut sink).await;
            // `SE:672-680`: the refusal's message, else the tab's final `explainError`.
            let message: Option<SharedString> = match outcome {
                Err(refusal) => this.read_with(cx, |_, cx| t(cx, refusal.toast_key())).ok(),
                Ok(_) => this
                    .read_with(cx, |this, cx| {
                        let error = this.model.read(cx).explain().error.clone()?;
                        Some(SharedString::from(if translated { ExplainViewer::error_text(&error, cx) } else { error }))
                    })
                    .ok()
                    .flatten(),
            };
            if let Some(message) = message {
                let _ = cx.update(|cx| Toast::show(message, EXPLAIN_ERROR_TOAST, cx));
            }
        })
        .detach();
    }

    /// `cancelTabExplain` (`QS:7366-7379`): the state is invalidated locally first (no later stage
    /// can start, a late answer is dropped), then the backend is asked to cancel the execution. A
    /// cancel after completion finds no execution id and does nothing.
    pub fn cancel_explain(&mut self, cx: &mut Context<Self>) {
        if !self.is_explaining(cx) {
            return;
        }
        let mut cancelled = None;
        self.update_explain(|state| cancelled = state.invalidate(), cx);
        let Some(id) = cancelled else { return };
        // The future starts when called; awaiting it only collects the answer.
        let answer = self.explain_backend.cancel(&id);
        cx.spawn(async move |_, _| {
            let _ = answer.await;
        })
        .detach();
    }

    // ---- editor / results divider ----

    /// The result pane's share of the editor + result area (0..1): the live value while dragging, else
    /// the saved `dbx-shared-results-pane-size` (one value for every tab, `resultPaneSize`), else 32 %.
    pub fn results_fraction(&self, cx: &App) -> f32 {
        self.splitter.live_fraction().unwrap_or_else(|| stored_results_fraction(cx))
    }

    /// Mouse down on the divider: a double click maximizes the result pane (`maximizePanes`), any
    /// other starts a drag. The press focuses the divider (so the arrow keys work while the button
    /// is held); a double click is over at once, so the editor gets the focus back.
    fn results_divider_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.click_count == 2 {
            save_results_fraction(self.splitter.maximized_fraction(), cx);
            self.return_focus_to_editor(window, cx);
        } else {
            let current = self.results_fraction(cx);
            self.splitter.begin_drag(event.position, current);
        }
        cx.notify();
    }

    fn results_divider_moved(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.splitter.is_dragging() {
            return;
        }
        if event.pressed_button == Some(MouseButton::Left) {
            if self.splitter.drag_to(event.position).is_some() {
                cx.notify();
            }
        } else {
            self.results_divider_up(window, cx);
        }
    }

    /// Mouse up: the new size is saved (`onSharedResultResized`) once the pointer moved. A drag (or a
    /// click) that ends gives the keyboard focus back to the SQL editor, so `Cmd+Enter` keeps working;
    /// only a divider focused with Tab, or while the button is held, keeps the arrow keys.
    fn results_divider_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_dragging = self.splitter.is_dragging();
        if let Some(fraction) = self.splitter.end_drag() {
            save_results_fraction(fraction, cx);
        }
        if was_dragging {
            self.return_focus_to_editor(window, cx);
        }
        cx.notify();
    }

    /// Moves the focus from the divider to the SQL editor once the current event is dispatched
    /// (the divider takes it on the press); a focus that is elsewhere stays.
    fn return_focus_to_editor(&self, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.editor.focus_handle(cx);
        self.splitter.return_focus(&editor, window, cx);
    }

    /// Arrow keys on the focused divider: 5 % steps (`keyboardStep`).
    fn results_divider_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let current = self.results_fraction(cx);
        if let Some(fraction) = self.splitter.key_fraction(&event.keystroke.key, current) {
            save_results_fraction(fraction, cx);
            cx.stop_propagation();
            cx.notify();
        }
    }

    // ---- results and closing ----

    /// `clearQueryResults` (`Mod+W`, `App.vue:3195`): drops the displayed result and every run.
    /// `false` while executing and when there is nothing to clear.
    pub fn clear_results(&mut self, cx: &mut Context<Self>) -> bool {
        self.model.update(cx, |model, cx| model.update_results(cx, |results| results.clear()))
    }

    /// `closeTab` for a query tab (`queryStore.ts:3454`): rolls the open transaction back, cancels
    /// the running execution and closes the tab's client sessions. The workspace calls it before it
    /// drops the tab. The task runs on its own: dropping the tab does not stop it.
    pub fn close_session(&mut self, cx: &mut Context<Self>) -> Task<()> {
        self.closed = true;
        self.drop_monitor(cx);
        let executor = self.executor.clone();
        let (tab_id, target) = (self.tab_id.clone(), self.target.clone());
        let transaction = self.run_state.txn_session.take();
        let execution_id = self.execution.take().map(|running| running.ticket.execution_id);
        // `if (tab.isExplaining) void cancelTabExplain(id)` (`QS:3472`).
        self.cancel_explain(cx);
        cx.spawn(async move |_, _| {
            if let Some(id) = execution_id {
                if let Err(error) = executor.cancel(&id).await {
                    eprintln!("DBX_GPUI close-cancel-error {error}");
                }
            }
            executor.close_tab_session(&tab_id, &target, transaction.as_deref()).await;
        })
    }

    /// `rollbackTabTransaction(tab, { resetAutoCommit: true })` (`queryStore.ts:4172-4180`), the
    /// `keep-tabs-keep-results` policy of a closed connection or database: an open manual
    /// transaction is rolled back (detached, `void rollbackTransaction`) and forgotten, `autoCommit`
    /// goes back to the new-tab default (auto, see parity-gaps "New tab transaction mode") and the
    /// auto-rolled-back notice clears. The results stay.
    pub fn rollback_for_disconnect(&mut self, cx: &mut Context<Self>) {
        let session = self.run_state.txn_session.clone();
        self.update_run_state(
            |state| {
                state.txn_session = None;
                state.txn_auto_rolled_back = false;
                state.auto_commit = true;
            },
            cx,
        );
        if let Some(session) = session {
            self.end_session(session, false, cx);
        }
    }

    /// `releaseTabsWhere` for a query tab (`queryStore.ts:4043-4064`), the `keep-tabs-clear-results`
    /// policy: [`Self::rollback_for_disconnect`], a running execution is cancelled
    /// (`void cancelTabExecution`), the tab's client sessions on its target close
    /// (`void closeClientConnectionSession`) and the results go (`clearResultRuns` +
    /// `clearResultPayload`). The tab stays open and usable.
    pub fn release_for_disconnect(&mut self, cx: &mut Context<Self>) {
        self.rollback_for_disconnect(cx);
        if self.is_executing(cx) {
            self.cancel(cx);
        }
        // `if (tab.isExplaining) void cancelTabExplain(tab.id)` (`QS:4055`): the plan stays.
        self.cancel_explain(cx);
        let executor = self.executor.clone();
        let (tab_id, target) = (self.tab_id.clone(), self.target.clone());
        cx.spawn(async move |_, _| executor.close_client_sessions(&tab_id, &target).await).detach();
        self.clear_results(cx);
    }
}

/// Where `run_explain` reads and writes the tab (`tabs.find(id)`): every write goes through
/// [`QuerySurface::update_explain`], so the run state, the toolbar and the viewer follow. A tab that
/// is gone is never current.
struct SurfaceSink {
    surface: WeakEntity<QuerySurface>,
    cx: AsyncApp,
}

impl ExplainSink for SurfaceSink {
    fn is_current(&mut self, execution_id: &str) -> bool {
        self.surface
            .read_with(&self.cx, |this, cx| this.model.read(cx).explain().is_current(execution_id))
            .unwrap_or(false)
    }

    fn update(&mut self, f: &mut dyn FnMut(&mut ExplainState)) {
        let _ = self.surface.update(&mut self.cx, |this, cx| this.update_explain(|state| f(state), cx));
    }
}

/// `sqlExecutionSnapshotForRange` resolved: the trimmed text of a selection or statement range and
/// the byte offset of its first non-blank character (`selectionFrom + leadingWhitespace`). `None`
/// for blank text.
fn snapshot_for_range(text: &str, from: usize) -> Option<(String, usize)> {
    let trimmed = rules::js_trim(text);
    if trimmed.is_empty() {
        return None;
    }
    let leading = text.len()
        - text.trim_start_matches(|ch: char| (ch as u32) <= 0xFFFF && rules::is_js_ws(ch as u32 as u16)).len();
    Some((trimmed.to_string(), from + leading))
}

/// The toast of a Preview changes without a DML statement (`editor.previewChangesNoStatement`).
pub const PREVIEW_NO_STATEMENT_TOAST: Duration = Duration::from_millis(3_000);
/// The toast of a Preview changes that failed.
pub const PREVIEW_FAILED_TOAST: Duration = Duration::from_millis(4_000);

// ---- P2.8 Task 8: picker, statement ranges, Preview changes, context menu, recovery ----

impl QuerySurface {
    /// The open execution target picker.
    pub fn target_picker(&self) -> Option<&Entity<TargetPicker>> {
        self.picker.as_ref().map(|(picker, _)| picker)
    }

    /// Opens the picker on `candidates`, the first one previewed (QE:1017-1022).
    fn open_target_picker(
        &mut self,
        candidates: Vec<rules::ExecutionCandidate>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_target_picker(window, cx);
        let first = candidates.first().map(|candidate| candidate.from..candidate.to);
        let picker = cx.new(|cx| TargetPicker::new(candidates, window, cx));
        let subscription = cx.subscribe_in(&picker, window, |this, picker, event: &TargetPickerEvent, window, cx| {
            match event {
                // `onPickerActiveIndexChange`: the active candidate is previewed.
                TargetPickerEvent::ActiveChanged(index) => {
                    let range = picker.read(cx).candidates().get(*index).map(|c| c.from..c.to);
                    this.editor.update(cx, |editor, cx| editor.set_execution_preview_range(range, cx));
                }
                // `onPickerConfirm`: close, then run the candidate's range.
                TargetPickerEvent::Confirm(candidate) => {
                    let candidate = candidate.clone();
                    this.close_target_picker(window, cx);
                    this.run_candidate(&candidate, false, cx).detach();
                }
                TargetPickerEvent::Cancel => this.close_target_picker(window, cx),
            }
        });
        let focus = picker.read(cx).focus_handle().clone();
        self.picker = Some((picker, subscription));
        self.editor.update(cx, |editor, cx| editor.set_execution_preview_range(first, cx));
        window.focus(&focus, cx);
        cx.notify();
    }

    /// The picker over the editor (`executionPickerAnchor`, QE:1052-1066): centred, 8 px under the
    /// caret, kept 12 px inside the editor.
    fn render_target_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (picker, _) = self.picker.as_ref()?;
        let picker = picker.clone();
        let count = picker.read(cx).candidates().len().max(1) as f32;
        let (bounds, caret_bottom) = self.editor.update(cx, |editor, cx| editor.caret_anchor(window, cx))?;
        let width = crate::workspace::metrics::ds_px(super::target_picker::PICKER_WIDTH, window)
            .min(window.viewport_size().width - crate::workspace::metrics::ds_px(32., window));
        let height = crate::workspace::metrics::ds_px(40. + count * 36., window);
        let margin = crate::workspace::metrics::ds_px(12., window);
        let gap = crate::workspace::metrics::ds_px(8., window);
        let max_top = (bounds.bottom() - height - margin).max(bounds.top() + margin);
        let top = (caret_bottom + gap).min(max_top);
        let left = bounds.left() + bounds.size.width / 2. - width / 2.;
        Some(
            gpui_kit::deferred(gpui_kit::anchored().position(gpui_kit::point(left, top)).child(picker))
                .with_priority(2)
                .into_any_element(),
        )
    }

    /// `closePicker`: the preview clears and the editor takes the focus back.
    fn close_target_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.take().is_none() {
            return;
        }
        self.editor.update(cx, |editor, cx| editor.set_execution_preview_range(None, cx));
        let focus = self.editor.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// `previewStatementRange` (`focus` false: the caret moves to the start and the range is
    /// highlighted) and `focusStatementRange` (`focus` true: the range is selected and the editor
    /// focused), `QE:1082-1116`. The range is a byte range of the editor text.
    pub fn preview_statement_range(
        &mut self,
        range: Option<std::ops::Range<usize>>,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor.update(cx, |editor, cx| editor.preview_statement_range(range, focus, window, cx));
    }

    /// The editor context menu's requests.
    fn on_context_request(&mut self, request: &EditorContextRequest, window: &mut Window, cx: &mut Context<Self>) {
        match request {
            EditorContextRequest::Execute => self.run_with_picker(window, cx),
            EditorContextRequest::ExecuteInNewResult => self.run_in_new_result(window, cx),
            EditorContextRequest::PreviewChanges(sql) => self.request_preview_changes(Some(sql.clone()), window, cx),
            EditorContextRequest::Export { sql, format } => self.export_query(sql.clone(), *format, window, cx),
            EditorContextRequest::Object { action, target } => {
                cx.emit(QuerySurfaceEvent::ObjectAction { action: *action, target: target.clone() })
            }
        }
    }

    /// `requestPreviewChanges(stackSql)` (`QE:1572-1606`): the DML at the caret becomes the read-only
    /// SELECT of `build_dml_change_preview_sql` (built again with the target columns for a single
    /// table), run in a new result under the `editor.previewChangesComment` comment.
    pub fn request_preview_changes(&mut self, stack_sql: Option<String>, _window: &mut Window, cx: &mut Context<Self>) {
        let mut sql = stack_sql.map(|sql| rules::js_trim(&sql).to_string()).unwrap_or_default();
        if sql.is_empty() {
            sql = self.editor.read(cx).preview_dml_candidate(None, cx);
        }
        if sql.is_empty() {
            Toast::show(t(cx, "editor.previewChangesNoStatement"), PREVIEW_NO_STATEMENT_TOAST, cx);
            return;
        }
        let database_type = self.connection.as_ref().map(|config| effective_database_type(config).to_string());
        let identifier_quote =
            crate::connections::identifier_quote::connection_identifier_quote(self.connection.as_ref());
        let connection_id = self.target.connection_id.clone();
        let database = self.target.database.clone();
        let state = self.executor.state().clone();
        self.preview_task = cx.spawn(async move |this, cx| {
            let options = dbx_core::dml_preview_sql::DmlChangePreviewSqlOptions {
                sql: sql.clone(),
                database_type: database_type.clone(),
                identifier_quote: identifier_quote.clone(),
                columns: None,
            };
            let built = cx
                .background_executor()
                .spawn(async move { dbx_core::dml_preview_sql::build_dml_change_preview_sql(options) })
                .await;
            let mut preview = match built {
                Ok(preview) => preview,
                Err(error) => {
                    let _ = this.update(cx, |_, cx| Toast::show(error.into(), PREVIEW_FAILED_TOAST, cx));
                    return;
                }
            };
            // A single target table: its columns interleave the new values (`QE:1584-1596`).
            let table = (preview.tables.len() == 1 && !connection_id.is_empty() && !database.is_empty())
                .then(|| preview.tables[0].clone())
                .and_then(|table| table.table.clone().map(|name| (table.schema.clone().unwrap_or_default(), name)));
            if let Some((schema, table)) = table {
                let columns = match crate::services::runtime() {
                    Ok(runtime) => {
                        let (connection_id, database) = (connection_id.clone(), database.clone());
                        runtime
                            .spawn(async move {
                                dbx_core::schema::get_columns_core(&state, &connection_id, &database, &schema, &table)
                                    .await
                                    .map(|columns| columns.into_iter().map(|c| c.name).collect::<Vec<_>>())
                                    .ok()
                            })
                            .await
                            .ok()
                            .flatten()
                    }
                    Err(_) => None,
                };
                if let Some(columns) = columns.filter(|columns| !columns.is_empty()) {
                    let options = dbx_core::dml_preview_sql::DmlChangePreviewSqlOptions {
                        sql: sql.clone(),
                        database_type,
                        identifier_quote,
                        columns: Some(columns),
                    };
                    let rebuilt = cx
                        .background_executor()
                        .spawn(async move { dbx_core::dml_preview_sql::build_dml_change_preview_sql(options) })
                        .await;
                    match rebuilt {
                        Ok(rebuilt) => preview = rebuilt,
                        Err(error) => {
                            let _ = this.update(cx, |_, cx| Toast::show(error.into(), PREVIEW_FAILED_TOAST, cx));
                            return;
                        }
                    }
                }
            }
            let _ = this.update(cx, |this, cx| {
                let comment = t_args(cx, "editor.previewChangesComment", &[("operation", preview.operation.as_str())]);
                let sql = format!("/* {comment} */\n{}", preview.sql);
                // `emit("executeInNewResultTab", sql)` → `tryExecuteInNewResultTab(sql)`.
                this.run_source(RunSource::Text(sql), true, cx).detach();
            });
        });
    }

    /// `handleExportQuery` + `exportQuerySqlDirect` (`CA:1233-1245`, `QS:7943`): the save panel, then
    /// the query is streamed to the file by `start_query_result_export` on the dbx-core runtime.
    pub fn export_query(
        &mut self,
        sql: String,
        format: QueryExportFormat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if rules::js_trim(&sql).is_empty() {
            return;
        }
        let Some(db_type) = self.connection.as_ref().and_then(effective_type) else { return };
        let name = format!("query-result.{}", format.as_str());
        let directory = dirs::download_dir().or_else(dirs::home_dir).unwrap_or_default();
        let receiver = cx.prompt_for_new_path(&directory, Some(&name));
        let settings = crate::grid::export::ExportSettings::from_view(&editor_settings(cx));
        let connection = self.connection.clone();
        let target = self.target.clone();
        let tab_id = self.tab_id.clone();
        let state = self.executor.state().clone();
        let global_timeout = global_timeouts(&editor_settings(cx)).query_secs;
        let inherit = inheritance_for(&target.connection_id, &editor_settings(cx)).query;
        cx.spawn_in(window, async move |_, cx| {
            let Ok(Ok(Some(path))) = receiver.await else { return };
            let export_id = uuid::Uuid::new_v4().to_string();
            let execution_id = uuid::Uuid::new_v4().to_string();
            let file_path = path.to_string_lossy().into_owned();
            let request = dbx_app::export::QueryResultExportRequest {
                export_id: export_id.clone(),
                connection_id: target.connection_id.clone(),
                database: target.database.clone(),
                schema: target.schema.clone(),
                catalog: None,
                sql: sql.clone(),
                query_base_sql: sql,
                setup_sql: Vec::new(),
                database_type: db_type,
                use_agent_cursor: crate::grid::export::uses_agent_cursor_for_query(
                    connection.as_ref().map(|config| &config.db_type),
                    connection.as_ref().and_then(|config| config.driver_profile.as_deref()),
                ),
                file_path: file_path.clone(),
                format: format.as_str().to_string(),
                insert_mode: Default::default(),
                csv_quote_mode: settings.csv_quote_mode,
                include_sql_sheet: false,
                page_size: settings.batch_size,
                row_limit: settings.row_limit,
                total_rows: None,
                timeout_secs: connection
                    .as_ref()
                    .map(|config| rules::query_timeout_secs_with_inherit(config, inherit, global_timeout)),
                keyset_optimization_enabled: settings.keyset_optimization,
                client_session_id: Some(format!("{tab_id}:export:{export_id}")),
                execution_id: Some(execution_id.clone()),
                date_time_format: None,
                export_table_name: None,
                export_column_types: None,
                numeric_column_right_align: settings.numeric_right_align,
                column_comments: None,
                auto_filter: None,
                identifier_quote: crate::connections::identifier_quote::connection_identifier_quote(
                    connection.as_ref(),
                ),
            };
            let (tx, mut rx) = futures::channel::mpsc::unbounded::<dbx_app::export::TableExportProgress>();
            let Ok(runtime) = crate::services::runtime() else { return };
            // `QS:7979-7995`: the task is registered when the export starts, with the cancel that also
            // stops the running query.
            let tracked_id = export_id.clone();
            let cancel =
                crate::tasks::table_export_cancel_handler(state.clone(), export_id.clone(), Some(execution_id));
            let _ = cx.update(|_, cx| {
                crate::tasks::track_table_export(cx, "Query Result", format.as_str(), &file_path, &tracked_id, cancel)
            });
            let failed = tx.clone();
            runtime.spawn(async move {
                let progress = move |update: dbx_app::export::TableExportProgress| {
                    let _ = tx.unbounded_send(update);
                };
                if let Err(error) = dbx_app::export::start_query_result_export(state, request, progress) {
                    let _ = failed.unbounded_send(dbx_app::export::TableExportProgress {
                        export_id,
                        table_name: String::new(),
                        rows_exported: 0,
                        total_rows: None,
                        status: dbx_app::export::ExportStatus::Error,
                        error_message: Some(error),
                    });
                }
            });
            let mut ended = false;
            while let Some(update) = rx.next().await {
                let _ = cx.update(|_, cx| crate::tasks::track_table_export_progress(cx, &tracked_id, &update));
                ended = !matches!(
                    update.status,
                    dbx_app::export::ExportStatus::Running | dbx_app::export::ExportStatus::Writing
                );
                match update.status {
                    dbx_app::export::ExportStatus::Done => {
                        let _ =
                            cx.update(|_, cx| Toast::show(t(cx, "grid.exported"), Duration::from_millis(2_000), cx));
                        break;
                    }
                    dbx_app::export::ExportStatus::Error => {
                        let message = update.error_message.unwrap_or_default();
                        let _ = cx.update(|_, cx| {
                            Toast::show(
                                t_args(cx, "grid.exportFailed", &[("message", message.as_str())]),
                                Duration::from_millis(5_000),
                                cx,
                            )
                        });
                        break;
                    }
                    dbx_app::export::ExportStatus::Cancelled => break,
                    _ => {}
                }
            }
            if !ended {
                // The run stopped without a terminal event: the row must not spin forever. Its error
                // is `exportProgress.error` ("Export failed"), so it reads in the UI language.
                let _ = cx.update(|_, cx| {
                    let stopped = dbx_app::export::TableExportProgress {
                        export_id: tracked_id.clone(),
                        table_name: String::new(),
                        rows_exported: 0,
                        total_rows: None,
                        status: dbx_app::export::ExportStatus::Error,
                        error_message: Some(t(cx, "exportProgress.error").to_string()),
                    };
                    crate::tasks::track_table_export_progress(cx, &tracked_id, &stopped)
                });
            }
        })
        .detach();
    }

    /// The batch recovery bar (`dismissBatchRecovery`, `resumeBatchExecution`, `CA:1189-1195`,
    /// `queryStore.resumeBatchSql`).
    pub fn recover_batch(&mut self, action: RecoveryAction, cx: &mut Context<Self>) {
        let Some(recovery) = self.model.read(cx).recovery() else { return };
        if action == RecoveryAction::Stop {
            self.model.update(cx, |model, cx| model.dismiss_recovery(cx));
            return;
        }
        let (batch, previous) = {
            let results = self.model.read(cx).results();
            (results.batch().cloned(), results.displayed_sets())
        };
        let (Some(batch), Some(source)) = (batch, self.batch_source.clone()) else { return };
        let start = if action == RecoveryAction::Retry {
            recovery.failed_statement_index
        } else {
            recovery.failed_statement_index + 1
        };
        // `batchSqlRecoverySql(batch, start)`: the submitted SQL from the statement on.
        let Some(item) = batch.items.get(start) else { return };
        let Some(relative) = item.from.checked_sub(source.source_offset) else { return };
        let Some(sql) = source.sql.get(relative..).map(str::to_string).filter(|_| relative < source.sql.len()) else {
            return;
        };
        let resume =
            BatchResume { batch: super::results::QueryResults::prepare_batch_recovery(&batch, start), previous, start };
        let options = RunOptions {
            source_offset: Some(item.from),
            resume: Some(resume),
            continue_on_error: Some(action == RecoveryAction::SkipAll),
            ..RunOptions::default()
        };
        self.run_sql(sql, options, cx).detach();
    }
}

// ---- result runtime cache (P2.7 Task 7, P2.4 Ruling R3) ----

/// What the surface tracks of its rows in the result cache.
#[derive(Default)]
struct CacheTracking {
    /// The tab is the workspace's active tab: its displayed result is never evicted (`QS:2151`).
    front: bool,
    /// The payload last written to each run's own row (`persistResultRun`).
    persisted: HashMap<u64, PayloadIdentity>,
    /// The streaming execution (MONITOR) whose first publish was written: later publishes wait for the end of
    /// the run, as Vue persists a stream twice (`QS:5845-5848`, `:6894`), never per flush.
    stream_written: Option<String>,
    /// Test seam: the service the writes go to (the app's needs `Services`).
    #[cfg(test)]
    test_service: Option<ResultCacheService>,
    /// Test seam: how many active-run writes were issued.
    #[cfg(test)]
    run_writes: usize,
    /// Runs whose eviction write is in flight.
    evicting: HashSet<u64>,
    /// Runs whose eviction write failed, with the payload it was for: not retried for that payload
    /// (Vue retries only on its next `evictInactiveResultRunPayloads`).
    failed: HashMap<u64, PayloadIdentity>,
    /// Runs being read back.
    loading: HashSet<u64>,
    /// The tab's evicted result is being read back.
    loading_displayed: bool,
}

/// `Date.now()`.
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
}

/// The snapshot `persistResultRun` writes under a run's own key: the run with its result, active.
fn run_snapshot(run: &ResultRun) -> ResultSnapshot {
    ResultSnapshot {
        displayed: None,
        runs: vec![SnapshotRun::from_run(run, true)],
        active_run_id: Some(run.uid.clone()),
        cached_at: now_ms(),
    }
}

impl QuerySurface {
    /// The cache, unless the policy disables it or the app has no storage (Ruling R11).
    fn result_cache(cx: &App) -> Option<ResultCacheService> {
        ResultCacheService::for_app(cx)
    }

    /// The tab's runs and evicted result as the open-tabs payload saved them (P2.7 Task 6 / 7): nothing is
    /// read until shown.
    pub fn restore_results(&mut self, saved: &PersistedResults, cx: &mut Context<Self>) {
        self.model.update(cx, |model, cx| model.update_results(cx, |results| results.restore_persisted(saved)));
    }

    /// The tab became (or stopped being) the workspace's active tab. In front, the result counts as
    /// accessed (`touchResult`, `QS:7486-7496`) and an evicted result is read back (`reloadEvictedTab`,
    /// `App.vue:1270`).
    pub fn set_front(&mut self, front: bool, cx: &mut Context<Self>) {
        self.cache.front = front;
        if front {
            self.model.update(cx, |model, _| model.update_results_quietly(QueryResults::touch));
            self.reload_evicted(false, cx);
        }
    }

    /// Whether the tab is the workspace's active tab.
    pub fn is_front(&self) -> bool {
        self.cache.front
    }

    /// After every change of the results: the stale rows are deleted, a run that became active without its
    /// payload is read back, the active run is written to its row when its payload changed
    /// (`persistResultRun` from `captureDisplayedResultRun` / `syncActiveResultRunFromDisplayed`), and every
    /// other run with a payload is written and dropped from memory (`evictInactiveResultRunPayloads`,
    /// `QS:1873-1890`).
    fn sync_result_cache(&mut self, cx: &mut Context<Self>) {
        let (deletes, load) = self.model.update(cx, |model, _| {
            model.update_results_quietly(|results| (results.take_pending_deletes(), results.take_active_load_request()))
        });
        #[cfg(test)]
        let test_service = self.cache.test_service.clone();
        #[cfg(not(test))]
        let test_service: Option<ResultCacheService> = None;
        let Some(cache) = test_service.or_else(|| Self::result_cache(cx)) else { return };
        for key in deletes {
            // Spawned on the runtime at once; nothing waits for it.
            drop(cache.delete(key));
        }
        if let Some(id) = load {
            self.load_run(id, false, cx);
        }
        let live: HashSet<u64> = self.model.read(cx).results().runs().iter().map(|run| run.id).collect();
        self.cache.persisted.retain(|id, _| live.contains(id));
        self.cache.failed.retain(|id, _| live.contains(id));
        self.persist_active_run(&cache, cx);
        self.evict_inactive_runs(&cache, cx);
    }

    /// `persistResultRun` for the active run, once per payload.
    fn persist_active_run(&mut self, cache: &ResultCacheService, cx: &mut Context<Self>) {
        let stream = self.model.read(cx).results().streaming_execution_id().map(str::to_string);
        if stream.is_some() && self.cache.stream_written == stream {
            return;
        }
        let (id, key, identity, snapshot) = {
            let results = self.model.read(cx).results();
            let Some(run) = results.active_loaded_run() else { return };
            let identity = run.displayed.identity();
            if self.cache.persisted.get(&run.id) == Some(&identity) {
                return;
            }
            (run.id, run_cache_key(&self.tab_id, &run.uid), identity, run_snapshot(run))
        };
        self.cache.persisted.insert(id, identity);
        if stream.is_some() {
            self.cache.stream_written = stream;
        }
        #[cfg(test)]
        {
            self.cache.run_writes += 1;
        }
        let owner = Some(self.target.connection_id.clone());
        let marked = key.clone();
        self.model
            .update(cx, |model, _| model.update_results_quietly(|results| results.mark_run_persisted(id, marked)));
        drop(cache.write(key, snapshot, owner));
    }

    /// `evictInactiveResultRunPayloads`: each run other than the active one that still holds its payload is
    /// written, then dropped if it is still inactive with the same payload when the write lands. A failed
    /// write keeps the payload in memory (the only copy).
    fn evict_inactive_runs(&mut self, cache: &ResultCacheService, cx: &mut Context<Self>) {
        let candidates: Vec<(u64, String, PayloadIdentity, ResultSnapshot)> = {
            let results = self.model.read(cx).results();
            results
                .inactive_run_payloads()
                .into_iter()
                .filter(|run| !self.cache.evicting.contains(&run.id))
                .filter_map(|run| {
                    let identity = run.displayed.identity();
                    (self.cache.failed.get(&run.id) != Some(&identity))
                        .then(|| (run.id, run_cache_key(&self.tab_id, &run.uid), identity, run_snapshot(run)))
                })
                .collect()
        };
        let owner = self.target.connection_id.clone();
        for (id, key, identity, snapshot) in candidates {
            self.cache.evicting.insert(id);
            let marked = key.clone();
            self.model
                .update(cx, |model, _| model.update_results_quietly(|results| results.mark_run_persisted(id, marked)));
            let write = cache.write(key.clone(), snapshot, Some(owner.clone()));
            cx.spawn(async move |this, cx| {
                let written = write.await;
                let _ = this.update(cx, |this, cx| {
                    this.cache.evicting.remove(&id);
                    if !written {
                        this.cache.failed.insert(id, identity);
                        return;
                    }
                    this.cache.persisted.insert(id, identity.clone());
                    let dropped = this.model.update(cx, |model, cx| {
                        model.update_results(cx, |results| results.mark_run_evicted(id, key, &identity))
                    });
                    if let Some(payload) = dropped {
                        this.release_payloads(vec![payload], cx);
                    }
                });
            })
            .detach();
        }
    }

    /// Frees dropped payloads now: the pane forgets their grids, the rows are dropped, and the pages go back
    /// to the OS from a worker thread (`memory::release_after_free_in_background`, as a replaced result does).
    fn release_payloads(&mut self, payloads: Vec<Displayed>, cx: &mut Context<Self>) {
        let freed: usize =
            payloads.iter().flat_map(|payload| payload.sets.iter()).map(|set| set.result.rows.heap_bytes()).sum();
        drop(payloads);
        let model = self.model.clone();
        self.pane.update(cx, |pane, cx| pane.prune_grids(model.read(cx).results(), cx));
        crate::memory::release_after_free_in_background(freed);
    }

    /// `setActiveResultRun` → `restoreResultRunPayload` (`QS:1642-1689`): run `id` is read from its row.
    /// With `select`, a run that comes back is selected; one that does not toasts `tabs.missingResultRun`
    /// and the shown run stays. A read that lands after the run was removed or refilled is dropped.
    pub fn load_run(&mut self, id: u64, select: bool, cx: &mut Context<Self>) {
        let target = self
            .model
            .read(cx)
            .results()
            .runs()
            .iter()
            .find(|run| run.id == id && !run.loaded)
            .map(|run| (run.cache.key.clone(), run.uid.clone()));
        let Some((key, uid)) = target else { return };
        let (Some(cache), Some(key)) = (Self::result_cache(cx), key) else {
            self.run_missing(id, select, cx);
            return;
        };
        if !self.cache.loading.insert(id) {
            return;
        }
        let read = cache.read(key);
        cx.spawn(async move |this, cx| {
            let snapshot = read.await;
            let _ = this.update(cx, |this, cx| {
                this.cache.loading.remove(&id);
                let payload =
                    snapshot.and_then(|snapshot| snapshot.run_payload(&uid)).map(SnapshotDisplayed::into_displayed);
                let Some(payload) = payload else {
                    this.run_missing(id, select, cx);
                    return;
                };
                let identity = payload.identity();
                let restored = this.model.update(cx, |model, cx| {
                    model.update_results(cx, |results| results.restore_run_payload(id, payload))
                });
                if restored {
                    // The row holds exactly this payload: no write until it changes.
                    this.cache.persisted.insert(id, identity);
                    if select {
                        this.pane.update(cx, |pane, cx| pane.select_run(id, cx));
                    }
                }
            });
        })
        .detach();
    }

    fn run_missing(&mut self, id: u64, select: bool, cx: &mut Context<Self>) {
        self.model.update(cx, |model, cx| model.update_results(cx, |results| results.mark_run_missing(id)));
        if select {
            let message = t(cx, "tabs.missingResultRun");
            Toast::show(message, Duration::from_millis(super::result_pane::MISSING_RUN_TOAST_MS), cx);
        }
    }

    /// `reloadEvictedTab` (`QS:7624-7650`): an evicted result is read back from its row; a row that is
    /// missing or does not decode leaves the missing state (`grid.cachedResultUnavailable`). With
    /// `reexecute_on_missing` ("Run query again"), or when the result has no row at all, the tab's last
    /// SQL runs again.
    pub fn reload_evicted(&mut self, reexecute_on_missing: bool, cx: &mut Context<Self>) {
        let (evicted, key) = {
            let cache = self.model.read(cx).results().tab_cache();
            (cache.evicted, cache.key.clone())
        };
        if !evicted {
            return;
        }
        let Some(key) = key else {
            self.reexecute_evicted(cx);
            return;
        };
        let Some(cache) = Self::result_cache(cx) else {
            self.displayed_missing(reexecute_on_missing, cx);
            return;
        };
        if self.cache.loading_displayed {
            return;
        }
        self.cache.loading_displayed = true;
        let read = cache.read(key);
        cx.spawn(async move |this, cx| {
            let snapshot = read.await;
            let _ = this.update(cx, |this, cx| {
                this.cache.loading_displayed = false;
                match snapshot.and_then(|snapshot| snapshot.displayed) {
                    Some(displayed) => {
                        let displayed = displayed.into_displayed();
                        this.model.update(cx, |model, cx| {
                            model.update_results(cx, |results| results.restore_displayed(displayed))
                        });
                    }
                    None => this.displayed_missing(reexecute_on_missing, cx),
                }
            });
        })
        .detach();
    }

    fn displayed_missing(&mut self, reexecute: bool, cx: &mut Context<Self>) {
        self.model.update(cx, |model, cx| model.update_results(cx, QueryResults::mark_displayed_missing));
        if reexecute {
            self.reexecute_evicted(cx);
        }
    }

    /// `QS:7633-7650`: `resultEvicted = false`, then `lastExecutedSql ?? sql` runs again under its base SQL.
    fn reexecute_evicted(&mut self, cx: &mut Context<Self>) {
        let (sql, base) = {
            let results = self.model.read(cx).results();
            (results.last_executed_sql().map(str::to_string), results.base_sql().map(str::to_string))
        };
        self.model.update(cx, |model, cx| model.update_results(cx, QueryResults::clear_evicted));
        let sql = sql.unwrap_or_else(|| self.editor.read(cx).text(cx));
        if sql.trim().is_empty() {
            return;
        }
        let options =
            RunOptions { result_base_sql: Some(base.unwrap_or_else(|| sql.clone())), ..RunOptions::default() };
        self.run_sql(sql, options, cx).detach();
    }

    /// `evictCachedResult` (`QS:2148-2163`), asked by the workspace's trim: the displayed result is written
    /// under `tab:<id>:result` with the runs' metadata, then dropped from memory if the tab is still not in
    /// front, idle, and shows the same payload. `true` when it was dropped; a failed write keeps it.
    pub fn evict_cached_result(&mut self, cx: &mut Context<Self>) -> Task<bool> {
        let Some(cache) = Self::result_cache(cx) else { return Task::ready(false) };
        let built = {
            let results = self.model.read(cx).results();
            if self.cache.front || results.is_executing() {
                return Task::ready(false);
            }
            results.displayed().map(|displayed| {
                let active = results.active_run().and_then(|id| results.runs().iter().find(|run| run.id == id));
                let snapshot = ResultSnapshot {
                    displayed: Some(SnapshotDisplayed::from_displayed(displayed)),
                    runs: results.runs().iter().map(|run| SnapshotRun::from_run(run, false)).collect(),
                    active_run_id: active.map(|run| run.uid.clone()),
                    cached_at: now_ms(),
                };
                (displayed.identity(), snapshot)
            })
        };
        let Some((identity, snapshot)) = built else { return Task::ready(false) };
        let key = cache_key(&self.tab_id);
        let write = cache.write(key.clone(), snapshot, Some(self.target.connection_id.clone()));
        cx.spawn(async move |this, cx| {
            let written = write.await;
            this.update(cx, |this, cx| {
                // Keep the only recoverable copy when the write failed; a tab that came to the front or got
                // a new result meanwhile keeps it too.
                if !written || this.cache.front {
                    return false;
                }
                let dropped = this.model.update(cx, |model, cx| {
                    model.update_results(cx, |results| results.evict_displayed(key, &identity))
                });
                match dropped {
                    Some(payload) => {
                        this.release_payloads(vec![payload], cx);
                        true
                    }
                    None => false,
                }
            })
            .unwrap_or(false)
        })
    }

    /// Closing the tab (`closeTab`, `QS:3472-3480`): every cache row of the tab is deleted
    /// (`clearResultRunSnapshots`, `deleteTabResultSnapshot(tabResultCacheKey(id))`), every payload is dropped
    /// now and the freed pages go back to the OS (`memory::release_after_free_in_background`).
    pub fn discard_results_for_close(&mut self, cx: &mut Context<Self>) {
        let mut keys = {
            let results = self.model.read(cx).results();
            let mut keys = results.cache_keys();
            keys.push(cache_key(&self.tab_id));
            keys.extend(results.runs().iter().map(|run| run_cache_key(&self.tab_id, &run.uid)));
            keys
        };
        keys.sort();
        keys.dedup();
        let payloads = self.model.update(cx, |model, cx| model.update_results(cx, QueryResults::take_all_payloads));
        self.cache = CacheTracking::default();
        self.release_payloads(payloads, cx);
        if let Some(cache) = Self::result_cache(cx) {
            // Spawned on the runtime at once; the tab does not wait for it.
            drop(cache.delete_all(keys));
        }
    }

    /// The `tab_runtime_cache` keys this tab's results name (the startup prune keeps them).
    pub fn result_cache_keys(&self, cx: &App) -> Vec<String> {
        self.model.read(cx).results().cache_keys()
    }

    /// The rows of the displayed result and when it was last accessed, for the workspace's trim: `None`
    /// while nothing is shown.
    pub fn result_residency(&self, cx: &App) -> Option<(Vec<Arc<CompactResult>>, i64)> {
        let results = self.model.read(cx).results();
        results.displayed()?;
        Some((results.displayed_results(), results.accessed_at()))
    }
}

/// The saved result pane share (0..1): the store normalizes a missing or out-of-range value to 32 %.
fn stored_results_fraction(cx: &App) -> f32 {
    cx.try_global::<SettingsStore>().map_or(RESULTS_PANE_PERCENT, |store| store.get(SHARED_RESULTS_PANE_SIZE)) / 100.
}

/// Saves the share as `dbx-shared-results-pane-size` (percent). `SettingsStore::set` updates the cache and
/// queues the row for the store's writer task on `services::runtime()`: the UI thread never waits on the
/// database. Without a store (unit tests of other screens) nothing is saved.
fn save_results_fraction(fraction: f32, cx: &mut App) {
    if cx.has_global::<SettingsStore>() {
        cx.update_global::<SettingsStore, _>(|store, _| store.set(SHARED_RESULTS_PANE_SIZE, fraction * 100.));
    }
}

/// What the workspace draws for the shared result pane of the query tab in front
/// (`SqlEditorWorkspace.vue:257-315`), built from this tab's own divider and result pane.
pub struct SharedResultParts {
    /// `isResultPaneVisible`: the tab has output and its pane is open.
    pub visible: bool,
    /// The result pane's share of the area (0..1) while visible.
    pub fraction: f32,
    /// The measuring probe of the divider (an absolute full-size child of the area).
    pub probe: AnyElement,
    /// The divider (`shared-result-divider`), or the hidden one of a collapsed pane.
    pub divider: AnyElement,
    /// The result pane view, while visible.
    pub pane: Option<AnyElement>,
    /// The "Show results pane" button (`hasSharedOutput && !showResultPane`).
    pub pill: Option<AnyElement>,
}

impl QuerySurface {
    /// The workspace hosts the result pane (P2.7 Task 5).
    pub fn set_shared_results(&mut self, shared: bool, cx: &mut Context<Self>) {
        if self.shared_results != shared {
            self.shared_results = shared;
            cx.notify();
        }
    }

    pub fn shared_results(&self) -> bool {
        self.shared_results
    }

    /// `toggleResultsPane` (`ContentArea.vue:686-690`, `SqlEditorWorkspace.vue:164-170`): flips the
    /// results pane of this query tab. Without output there is nothing to show, so nothing flips and
    /// the key is not consumed (`App.vue:3133`).
    pub fn toggle_results_pane(&mut self, cx: &mut Context<Self>) -> bool {
        let model = self.model.clone();
        if !model.read(cx).has_query_output() {
            return false;
        }
        model.update(cx, |model, cx| {
            let open = model.pane_open();
            model.set_pane_open(!open, cx);
        });
        true
    }

    /// The SQL editor's focus handle (a group divider gives the focus back to it, as FB7 does).
    pub fn editor_focus_handle(&self, cx: &App) -> gpui_kit::FocusHandle {
        self.editor.focus_handle(cx)
    }

    /// The divider, the pane and the re-show button for the workspace's shared slot. The divider is
    /// this surface's [`Splitter`] (12..80 %, `dbx-shared-results-pane-size`); a drag that ends gives
    /// the focus back to this tab's editor (FB7).
    pub fn shared_results_parts(&mut self, cx: &mut Context<Self>) -> SharedResultParts {
        let theme = DbxTheme::get(cx);
        let model = self.model.read(cx);
        let visible = model.pane_open() && model.has_query_output();
        let pill = super::result_pane::show_pill(&self.model, cx);
        let fraction = self.results_fraction(cx);
        let divider = if visible {
            self.splitter
                .divider(
                    "shared-result-divider",
                    "shared-result-divider",
                    &theme,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        this.results_divider_down(event, window, cx)
                    }),
                    cx.listener(|this, event: &KeyDownEvent, _, cx| this.results_divider_key(event, cx)),
                )
                .into_any_element()
        } else {
            Splitter::collapsed_divider(SplitAxis::Rows).into_any_element()
        };
        let probe = self
            .splitter
            .probe(
                cx.listener(|this, event: &MouseMoveEvent, window, cx| this.results_divider_moved(event, window, cx)),
                cx.listener(|this, _: &MouseUpEvent, window, cx| this.results_divider_up(window, cx)),
            )
            .into_any_element();
        SharedResultParts {
            visible,
            fraction,
            probe,
            divider,
            pane: visible.then(|| self.pane.clone().into_any_element()),
            pill,
        }
    }
}

impl Render for QuerySurface {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let editor_toolbar = self.toolbar.clone();
        let picker = self.render_target_picker(window, cx);
        if self.shared_results {
            // The workspace draws the divider and the result pane below every group.
            return v_flex()
                .size_full()
                .bg(theme.content)
                .text_color(theme.foreground)
                .text_sm()
                .font(theme::ui_font(cx))
                .child(editor_toolbar)
                .child(
                    div()
                        .debug_selector(|| "editor-pane".into())
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .child(self.editor.clone())
                        .children(picker),
                );
        }
        // The shared result pane shows while there is output and the pane is open
        // (`isResultPaneVisible`, `SqlEditorWorkspace.vue:149`).
        let model = self.model.read(cx);
        let show_results = model.pane_open() && model.has_query_output();
        let pill = super::result_pane::show_pill(&self.model, cx);
        let fraction = self.results_fraction(cx);
        // `SqlEditorWorkspace.vue`: the splitter stays in the flow when the pane is collapsed, invisible
        // and without events.
        let divider = if show_results {
            self.splitter
                .divider(
                    "results-divider",
                    "results-divider",
                    &theme,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        this.results_divider_down(event, window, cx)
                    }),
                    cx.listener(|this, event: &KeyDownEvent, _, cx| this.results_divider_key(event, cx)),
                )
                .into_any_element()
        } else {
            Splitter::collapsed_divider(SplitAxis::Rows).into_any_element()
        };
        v_flex()
            .size_full()
            .bg(theme.content)
            .text_color(theme.foreground)
            .text_sm()
            .font(theme::ui_font(cx))
            .child(editor_toolbar)
            .child(
                v_flex()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(self.splitter.probe(
                        cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                            this.results_divider_moved(event, window, cx)
                        }),
                        cx.listener(|this, _: &MouseUpEvent, window, cx| this.results_divider_up(window, cx)),
                    ))
                    .child(
                        div()
                            .debug_selector(|| "editor-pane".into())
                            .relative()
                            .min_h_0()
                            // Both panes size as percentages of the area and shrink for the 3 px divider,
                            // as the splitpanes panes do.
                            .when(show_results, |pane| pane.h(relative(1. - fraction)))
                            .when(!show_results, |pane| pane.flex_1())
                            .child(self.editor.clone())
                            .children(picker)
                            .children(pill),
                    )
                    .child(divider)
                    .when(show_results, |column| {
                        column.child(
                            v_flex()
                                .debug_selector(|| "results-pane".into())
                                .h(relative(fraction))
                                .min_h_0()
                                .child(self.pane.clone()),
                        )
                    }),
            )
    }
}

mod redis_monitor;

#[cfg(test)]
mod redis_tests;

#[cfg(test)]
mod redis_monitor_tests;

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::sync::Arc;

    use gpui_kit::{TestAppContext, VisualTestContext};
    use serde_json::json;

    use super::super::fixture;
    use super::*;
    use crate::core_session::WIDE_FIXTURE_SQL;
    use crate::i18n::Locale;
    use crate::settings::editor::Platform;

    /// A slow SQLite query (a recursive CTE that would run for minutes).
    const SLOW_SQL: &str =
        "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 1000000000) SELECT count(*) FROM c";

    /// Query surface over a fresh fixture DB, rooted in `gpui_kit::component::Root` as in `main`.
    /// The window has no prompt layer, so every guard dialog fails closed.
    pub(crate) fn setup(cx: &mut TestAppContext, dir: &tempfile::TempDir) -> (Entity<QuerySurface>, VisualTestContext) {
        setup_in(cx, dir, false)
    }

    /// The surface next to the app's overlay layers, so the guard dialogs open (as in the workspace).
    struct WithDialogs {
        surface: Entity<QuerySurface>,
        overlay: Entity<crate::connection_dialog::overlay::OverlayHost>,
    }

    impl Render for WithDialogs {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.surface.clone()).child(self.overlay.clone())
        }
    }

    fn setup_in(
        cx: &mut TestAppContext,
        dir: &tempfile::TempDir,
        dialogs: bool,
    ) -> (Entity<QuerySurface>, VisualTestContext) {
        cx.executor().allow_parking(); // dbx-core runs on its own tokio threads
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            crate::editor::init(cx);
            cx.set_global(I18n::new(Locale::En));
        });
        let root = fixture::FixtureRoot::create_in(dir.path()).expect("fixture root");
        let session = fixture::open_fixture_session(&root).expect("fixture session");
        std::mem::forget(root); // `dir` owns the cleanup
        let slot = Rc::new(RefCell::new(None));
        let out = slot.clone();
        let window = cx.add_window(move |window, cx| {
            let surface = cx.new(|cx| QuerySurface::for_fixture(&session, fixture::DEFAULT_SQL, window, cx));
            *out.borrow_mut() = Some(surface.clone());
            if dialogs {
                let overlay = crate::connection_dialog::overlay::OverlayHost::install(window, cx);
                let host = cx.new(|_| WithDialogs { surface, overlay });
                gpui_kit::component::Root::new(host, window, cx)
            } else {
                gpui_kit::component::Root::new(surface, window, cx)
            }
        });
        let surface = slot.borrow_mut().take().expect("query surface view");
        let cx = VisualTestContext::from_window(window.into(), cx);
        if dialogs {
            cx.simulate_resize(gpui_kit::size(gpui_kit::px(1280.), gpui_kit::px(800.)));
        }
        (surface, cx)
    }

    /// Starts `sql` through `run_sql`; the flag turns true once the run is applied or refused.
    fn start_run(surface: &Entity<QuerySurface>, cx: &mut VisualTestContext, sql: &str) -> Rc<Cell<bool>> {
        let done = Rc::new(Cell::new(false));
        let flag = done.clone();
        let (surface, sql) = (surface.clone(), sql.to_string());
        cx.update(|_, cx| {
            let task = surface.update(cx, |surface, cx| surface.run_sql(sql, RunOptions::default(), cx));
            cx.spawn(async move |_| {
                task.await;
                flag.set(true);
            })
            .detach();
        });
        cx.run_until_parked();
        done
    }

    /// Pumps the foreground until `done` holds (dbx-core answers from another thread).
    pub(crate) fn wait_until(cx: &mut VisualTestContext, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
        for _ in 0..2_000 {
            cx.run_until_parked();
            if done(cx) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out");
    }

    fn block<T>(future: impl std::future::Future<Output = T>) -> T {
        crate::services::runtime().expect("runtime").block_on(future)
    }

    /// Rows of the history table (every run writes one).
    fn history(surface: &Entity<QuerySurface>, cx: &mut VisualTestContext) -> Vec<dbx_core::history::HistoryEntry> {
        let storage = cx.update(|_, cx| surface.read(cx).executor().state().storage.clone());
        block(async move { storage.load_history_entries(100, 0, None).await.unwrap_or_default() })
    }

    /// Runs `sql` through `run_sql` and waits for the answer to be applied.
    pub(crate) fn run_sql(surface: &Entity<QuerySurface>, cx: &mut VisualTestContext, sql: &str, options: RunOptions) {
        let done = Rc::new(Cell::new(false));
        let flag = done.clone();
        let (surface, sql) = (surface.clone(), sql.to_string());
        cx.update(|_, cx| {
            let task = surface.update(cx, |surface, cx| surface.run_sql(sql, options, cx));
            cx.spawn(async move |_| {
                task.await;
                flag.set(true);
            })
            .detach();
        });
        wait_until(cx, |_| done.get());
    }

    /// Presses `keys` and waits until `runs` runs have been applied (their history rows are written).
    fn press_run(surface: &Entity<QuerySurface>, cx: &mut VisualTestContext, keys: &str, runs: usize) {
        cx.simulate_keystrokes(keys);
        wait_until(cx, |cx| {
            history(surface, cx).len() >= runs && !cx.update(|_, cx| surface.read(cx).is_executing(cx))
        });
    }

    /// Records whether the tab ever entered the cancelling state (the answer can arrive before a test reads it).
    fn watch_cancelling(surface: &Entity<QuerySurface>, cx: &mut VisualTestContext) -> Rc<Cell<bool>> {
        let seen = Rc::new(Cell::new(false));
        let flag = seen.clone();
        cx.update(|_, cx| {
            cx.subscribe(surface, move |surface, event: &QuerySurfaceEvent, cx| {
                if *event == QuerySurfaceEvent::ExecutionStateChanged && surface.read(cx).run_state().cancelling {
                    flag.set(true);
                }
            })
            .detach();
        });
        seen
    }

    fn run_count(surface: &Entity<QuerySurface>, cx: &mut VisualTestContext) -> usize {
        cx.update(|_, cx| surface.read(cx).results(cx).runs().len())
    }

    fn first_column(surface: &Entity<QuerySurface>, cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|_, cx| {
            surface
                .read(cx)
                .results(cx)
                .displayed()
                .and_then(|d| d.active_set())
                .and_then(|set| set.result.columns.first().cloned())
        })
    }

    fn set_text(
        surface: &Entity<QuerySurface>,
        cx: &mut VisualTestContext,
        text: &str,
        selection: std::ops::Range<usize>,
    ) {
        let (surface, text) = (surface.clone(), text.to_string());
        cx.update(|window, cx| {
            let editor = surface.read(cx).editor().clone();
            editor.update(cx, |editor, cx| {
                editor.set_text(&text, window, cx);
                editor.select(selection, cx);
            });
            window.focus(&editor.focus_handle(cx), cx);
        });
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn run_wide_sql_holds_10000_by_20(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);

        let options = RunOptions { open_in_new_result: true, pagination: Some((10_000, 0)), ..RunOptions::default() };
        run_sql(&surface, &mut cx, WIDE_FIXTURE_SQL, options);

        cx.update(|_, cx| {
            let displayed = surface.read(cx).results(cx).displayed().expect("a result");
            let set = displayed.active_set().expect("active set");
            assert_eq!((set.result.rows.len(), set.result.columns.len()), (10_000, 20));
        });
    }

    /// FB1 acceptance: running the same query five times through the keyboard leaves one result and
    /// no runs.
    #[gpui_kit::test]
    fn five_runs_through_the_ui_leave_one_result(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        cx.run_until_parked();

        for run in 1..=5 {
            press_run(&surface, &mut cx, "cmd-enter", run);
        }

        assert_eq!(run_count(&surface, &mut cx), 0, "a re-run replaces the result, it does not add a run");
        cx.update(|_, cx| {
            let results = surface.read(cx).results(cx);
            assert!(results.displayed().is_some());
            assert_eq!(results.displayed().unwrap().active_set().map(|set| set.result.rows.len()), Some(3));
            assert!(results.active_run().is_none());
        });
        assert_eq!(history(&surface, &mut cx).len(), 5);
    }

    /// Acceptance: with auto-keep on (the pin), five runs give five runs.
    #[gpui_kit::test]
    fn auto_keep_through_the_ui_gives_five_runs(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        cx.run_until_parked();
        let pane = cx.update(|_, cx| surface.read(cx).result_pane().clone());
        cx.update(|_, cx| pane.update(cx, |pane, cx| pane.toggle_auto_keep(cx)));

        for run in 1..=5 {
            press_run(&surface, &mut cx, "cmd-enter", run);
        }

        assert_eq!(run_count(&surface, &mut cx), 5);
    }

    #[gpui_kit::test]
    fn mod_backslash_runs_into_new_result(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        cx.run_until_parked();

        press_run(&surface, &mut cx, "cmd-enter", 1);
        assert_eq!(run_count(&surface, &mut cx), 0);
        press_run(&surface, &mut cx, "cmd-\\", 2);

        // The first result was kept as Run 1 and the new one is Run 2.
        assert_eq!(run_count(&surface, &mut cx), 2);
    }

    #[gpui_kit::test]
    fn current_statement_runs_at_cursor(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        let text = "select 1 as one;\nselect 2 as two;\nselect 3 as three;";
        // The cursor is inside the second statement.
        let cursor = text.find("two").unwrap();
        set_text(&surface, &mut cx, text, cursor..cursor);

        press_run(&surface, &mut cx, "cmd-enter", 1);

        assert_eq!(first_column(&surface, &mut cx).as_deref(), Some("two"));
        let rows = history(&surface, &mut cx);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].sql.starts_with("select 2 as two"), "{}", rows[0].sql);
        assert!(!rows[0].sql.contains("one") && !rows[0].sql.contains("three"), "{}", rows[0].sql);
    }

    #[gpui_kit::test]
    fn selection_runs_selection(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        let text = "select 1 as one;\nselect 2 as two;\nselect 3 as three;";
        let start = text.find("select 3").unwrap();
        set_text(&surface, &mut cx, text, start..text.len());

        press_run(&surface, &mut cx, "cmd-enter", 1);

        assert_eq!(first_column(&surface, &mut cx).as_deref(), Some("three"));
    }

    #[gpui_kit::test]
    fn no_statement_at_cursor_toasts(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        // The cursor sits on a blank line between two statements.
        let text = "select 1;\n\n\nselect 2;";
        set_text(&surface, &mut cx, text, 11..11);

        cx.simulate_keystrokes("cmd-enter");
        cx.run_until_parked();

        let message = cx.update(|_, cx| Toast::message(cx));
        assert_eq!(message.as_deref(), Some("There is no executable statement at the cursor."));
        assert_eq!(NO_STATEMENT_TOAST, Duration::from_millis(3_000));
        assert!(history(&surface, &mut cx).is_empty(), "nothing ran");
    }

    /// The acceptance "multi-statement runs give chips", at the model level (the pane draws them).
    #[gpui_kit::test]
    fn multi_statement_gives_result_sets(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        run_sql(&surface, &mut cx, "select 1 as a; select 2 as b; select 3 as c", RunOptions::default());

        cx.update(|_, cx| {
            let results = surface.read(cx).results(cx);
            let displayed = results.displayed().expect("a result");
            assert_eq!(displayed.sets.len(), 3);
            assert_eq!(results.tabular_items().len(), 3);
            let statements: Vec<_> = displayed
                .sets
                .iter()
                .map(|set| set.source_statement.clone().unwrap_or_default().trim_end_matches(';').to_string())
                .collect();
            assert_eq!(statements, ["select 1 as a", "select 2 as b", "select 3 as c"]);
            let batch = displayed.batch.as_ref().expect("the batch is kept");
            assert_eq!((batch.total, batch.completed), (3, 3));
            // The default view of a multi-statement run is the setting's (`result`).
            assert_eq!(surface.read(cx).output_view(cx), OutputView::Result);
        });
    }

    /// `update t set x = 1` has no table: the Summary view (`defaultViewForResult`).
    #[gpui_kit::test]
    fn dml_switches_to_summary_view(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        // UPDATE is dangerous SQL (`DANGER_RE`): without the prompt the guard does not ask.
        cx.update(|_, cx| {
            let mut view = EditorSettingsView::defaults();
            view.set_confirm_dangerous_sql_execution(false);
            cx.set_global(view);
        });
        run_sql(&surface, &mut cx, "update users set name = 'Ada L.' where id = 1", RunOptions::default());

        cx.update(|_, cx| {
            let surface = surface.read(cx);
            assert_eq!(surface.output_view(cx), OutputView::Summary);
            let set = surface.results(cx).displayed().and_then(|d| d.active_set()).expect("a result");
            assert!(set.result.columns.is_empty());
            assert_eq!(set.result.affected_rows, 1);
        });
    }

    #[gpui_kit::test]
    fn history_written_after_run(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        run_sql(&surface, &mut cx, "select * from users", RunOptions::default());
        run_sql(&surface, &mut cx, "select * from missing_table", RunOptions::default());
        wait_until(&mut cx, |cx| history(&surface, cx).len() == 2);

        let rows = history(&surface, &mut cx);
        let ok = rows.iter().find(|row| row.sql == "select * from users").expect("the ok row");
        assert!(ok.success && ok.error.is_none());
        assert_eq!(ok.database, "main");
        assert_eq!(ok.activity_kind, "query");
        let failed = rows.iter().find(|row| row.sql == "select * from missing_table").expect("the failed row");
        assert!(!failed.success);
        assert!(failed.error.as_deref().is_some_and(|error| !error.is_empty()));
    }

    /// A failed statement is an error result in the pane, not a thrown error.
    #[gpui_kit::test]
    fn a_failed_statement_shows_an_error_result(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        run_sql(&surface, &mut cx, "select * from missing_table", RunOptions::default());

        cx.update(|_, cx| {
            let set = surface.read(cx).results(cx).displayed().and_then(|d| d.active_set()).expect("a result");
            assert!(set.is_error);
            assert!(set.error_text().contains("missing_table"), "{}", set.error_text());
            assert!(!surface.read(cx).is_executing(cx));
        });
    }

    /// `create table t9(x)` asks the workspace to reload the database node.
    #[gpui_kit::test]
    fn ddl_reports_a_metadata_refresh(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        let seen = Rc::new(RefCell::new(Vec::new()));
        let log = seen.clone();
        cx.update(|_, cx| {
            cx.subscribe(&surface, move |_, event: &QuerySurfaceEvent, _| {
                if let QuerySurfaceEvent::MetadataChanged(refresh, target) = event {
                    log.borrow_mut().push((refresh.clone(), target.database.clone()));
                }
            })
            .detach();
        });
        run_sql(&surface, &mut cx, "create table t9(x)", RunOptions::default());

        assert_eq!(*seen.borrow(), [(MetadataRefresh::Database { schema: None }, "main".to_string())]);
    }

    /// The toolbar's Run is Stop while executing: clicking it cancels (`onExecuteClick`).
    #[gpui_kit::test]
    fn toolbar_click_while_running_cancels(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        let done = Rc::new(Cell::new(false));
        let flag = done.clone();
        let started = surface.clone();
        cx.update(|_, cx| {
            let task = started.update(cx, |surface, cx| surface.run_sql(SLOW_SQL.into(), RunOptions::default(), cx));
            cx.spawn(async move |_| {
                task.await;
                flag.set(true);
            })
            .detach();
        });
        wait_until(&mut cx, |cx| cx.update(|_, cx| surface.read(cx).is_executing(cx)));
        cx.run_until_parked();

        let cancelling = watch_cancelling(&surface, &mut cx);
        let bounds = cx.debug_bounds("toolbar-run").expect("the Run button");
        cx.simulate_click(bounds.center(), gpui_kit::Modifiers::none());
        cx.run_until_parked();

        assert!(cancelling.get(), "Stop gives the cancelling state");
        wait_until(&mut cx, |_| done.get());
        assert!(!cx.update(|_, cx| surface.read(cx).is_executing(cx)));
    }

    /// Stop on a slow SQLite query: the cancelling state, then a cancelled error result.
    #[gpui_kit::test]
    fn cancel_slow_sqlite_query(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        let done = Rc::new(Cell::new(false));
        let flag = done.clone();
        let started = surface.clone();
        cx.update(|_, cx| {
            let task = started.update(cx, |surface, cx| surface.run_sql(SLOW_SQL.into(), RunOptions::default(), cx));
            cx.spawn(async move |_| {
                task.await;
                flag.set(true);
            })
            .detach();
        });
        wait_until(&mut cx, |cx| cx.update(|_, cx| surface.read(cx).is_executing(cx)));
        std::thread::sleep(Duration::from_millis(300));

        let cancelling = watch_cancelling(&surface, &mut cx);
        cx.update(|_, cx| surface.update(cx, |surface, cx| surface.cancel(cx)));
        cx.run_until_parked();
        assert!(cancelling.get(), "Stop gives the cancelling state");

        wait_until(&mut cx, |_| done.get());
        // The answer that arrives after a successful cancel is shown (Vue), here the cancel error.
        wait_until(&mut cx, |cx| cx.update(|_, cx| !surface.read(cx).is_executing(cx)));
        cx.update(|_, cx| {
            let set = surface.read(cx).results(cx).displayed().and_then(|d| d.active_set()).expect("a result");
            assert!(set.is_error, "a cancelled run ends as an error result");
            assert!(!surface.read(cx).results(cx).is_cancelling());
        });
    }

    /// Cancel with nothing running does nothing.
    #[gpui_kit::test]
    fn cancel_without_a_run_is_a_no_op(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        cx.update(|_, cx| surface.update(cx, |surface, cx| surface.cancel(cx)));
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| surface.read(cx).run_state().cancelling));
    }

    /// `Mod+W` first clears the results: `clear_results` is true once, then there is nothing left.
    #[gpui_kit::test]
    fn clear_results_clears_once(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        run_sql(&surface, &mut cx, "select 1", RunOptions { open_in_new_result: true, ..RunOptions::default() });

        assert!(cx.update(|_, cx| surface.update(cx, |surface, cx| surface.clear_results(cx))));
        assert!(!cx.update(|_, cx| surface.update(cx, |surface, cx| surface.clear_results(cx))));
        assert!(cx.update(|_, cx| surface.read(cx).results(cx).displayed().is_none()));
    }

    /// `clearQueryResults` is false for an executing tab: `Mod+W` then closes it.
    #[gpui_kit::test]
    fn clear_results_refuses_while_executing(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        cx.update(|_, cx| {
            surface.update(cx, |surface, cx| surface.run_sql(SLOW_SQL.into(), RunOptions::default(), cx).detach())
        });
        wait_until(&mut cx, |cx| cx.update(|_, cx| surface.read(cx).is_executing(cx)));

        assert!(!cx.update(|_, cx| surface.update(cx, |surface, cx| surface.clear_results(cx))));

        // Closing cancels the run.
        let close = cx.update(|_, cx| surface.update(cx, |surface, cx| surface.close_session(cx)));
        let finished = Rc::new(Cell::new(false));
        let flag = finished.clone();
        cx.update(|_, cx| {
            cx.spawn(async move |_| {
                close.await;
                flag.set(true);
            })
            .detach()
        });
        wait_until(&mut cx, |_| finished.get());
        wait_until(&mut cx, |cx| cx.update(|_, cx| !surface.read(cx).is_executing(cx)));
    }

    /// `closeTab` takes the open transaction session and leaves the tab without one.
    #[gpui_kit::test]
    fn close_session_takes_the_transaction(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        cx.update(|_, cx| {
            surface.update(cx, |surface, cx| {
                surface.update_run_state(|state| state.txn_session = Some("no-such-session".into()), cx)
            })
        });

        let close = cx.update(|_, cx| surface.update(cx, |surface, cx| surface.close_session(cx)));
        let finished = Rc::new(Cell::new(false));
        let flag = finished.clone();
        cx.update(|_, cx| {
            cx.spawn(async move |_| {
                close.await;
                flag.set(true);
            })
            .detach()
        });
        wait_until(&mut cx, |_| finished.get());

        assert_eq!(cx.update(|_, cx| surface.read(cx).run_state().txn_session.clone()), None);
    }

    /// Puts the tab in manual mode with an open (fake) transaction and the auto-rollback notice.
    fn open_fake_transaction(surface: &Entity<QuerySurface>, cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            surface.update(cx, |surface, cx| {
                surface.update_run_state(
                    |state| {
                        state.auto_commit = false;
                        state.txn_session = Some("no-such-session".into());
                        state.txn_auto_rolled_back = true;
                    },
                    cx,
                )
            })
        });
    }

    /// `keep-tabs-keep-results` (`rollbackDatabaseTransactions` -> `rollbackTabTransaction(tab,
    /// { resetAutoCommit: true })`, `queryStore.ts:4101-4103`, `:4172-4180`): the transaction is
    /// forgotten, auto-commit comes back, and the result stays on screen.
    #[gpui_kit::test]
    fn rollback_for_disconnect_keeps_the_results(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        run_sql(&surface, &mut cx, "select 1", RunOptions::default());
        open_fake_transaction(&surface, &mut cx);

        cx.update(|_, cx| surface.update(cx, |surface, cx| surface.rollback_for_disconnect(cx)));
        cx.run_until_parked();

        cx.update(|_, cx| {
            let state = surface.read(cx).run_state();
            assert_eq!((state.txn_session.clone(), state.auto_commit, state.txn_auto_rolled_back), (None, true, false));
            assert!(surface.read(cx).results(cx).displayed().is_some(), "the result stays");
        });
    }

    /// `keep-tabs-clear-results` on an idle query tab (`releaseTabsWhere`, `queryStore.ts:4043-4064`):
    /// the transaction rolls back with auto-commit reset, the results go, and the tab stays usable.
    #[gpui_kit::test]
    fn release_for_disconnect_clears_the_results_and_keeps_the_tab(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        run_sql(&surface, &mut cx, "select 1", RunOptions { open_in_new_result: true, ..RunOptions::default() });
        open_fake_transaction(&surface, &mut cx);

        cx.update(|_, cx| surface.update(cx, |surface, cx| surface.release_for_disconnect(cx)));
        cx.run_until_parked();

        cx.update(|_, cx| {
            let state = surface.read(cx).run_state();
            assert_eq!((state.txn_session.clone(), state.auto_commit, state.txn_auto_rolled_back), (None, true, false));
            let results = surface.read(cx).results(cx);
            assert!(results.displayed().is_none() && results.runs().is_empty(), "the results go");
        });

        // Not closed: the next run shows its result.
        run_sql(&surface, &mut cx, "select 2", RunOptions::default());
        assert!(cx.update(|_, cx| surface.read(cx).results(cx).displayed().is_some()));
    }

    /// `keep-tabs-clear-results` on a running query tab: `void cancelTabExecution` (`queryStore.ts:4054`).
    #[gpui_kit::test]
    fn release_for_disconnect_cancels_a_running_query(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        cx.update(|_, cx| {
            surface.update(cx, |surface, cx| surface.run_sql(SLOW_SQL.into(), RunOptions::default(), cx).detach())
        });
        wait_until(&mut cx, |cx| cx.update(|_, cx| surface.read(cx).is_executing(cx)));
        std::thread::sleep(Duration::from_millis(300));

        let cancelling = watch_cancelling(&surface, &mut cx);
        cx.update(|_, cx| surface.update(cx, |surface, cx| surface.release_for_disconnect(cx)));
        cx.run_until_parked();
        assert!(cancelling.get(), "the run is cancelled");
        wait_until(&mut cx, |cx| cx.update(|_, cx| !surface.read(cx).is_executing(cx)));
    }

    /// SQLite has no manual transactions: a manual-mode tab falls back to auto-commit (Vue's
    /// `supportsTransaction` gate), so there is never a session to roll back on close.
    #[gpui_kit::test]
    fn manual_mode_on_sqlite_falls_back_to_auto_commit(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        cx.update(|_, cx| {
            surface.update(cx, |surface, cx| surface.update_run_state(|state| state.auto_commit = false, cx))
        });

        run_sql(&surface, &mut cx, "select 1", RunOptions::default());

        cx.update(|_, cx| {
            let state = surface.read(cx).run_state();
            assert!(state.auto_commit, "forced back to auto-commit");
            assert!(state.txn_session.is_none());
        });
    }

    /// The Foundation memory property, now on runs: a wide result is released when its run is cleared.
    #[gpui_kit::test]
    fn closing_wide_run_frees_result(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        let options = RunOptions { open_in_new_result: true, pagination: Some((10_000, 0)), ..RunOptions::default() };
        run_sql(&surface, &mut cx, WIDE_FIXTURE_SQL, options);
        cx.run_until_parked();

        let weak = cx.update(|_, cx| {
            let results = surface.read(cx).results(cx);
            let set = results.displayed().and_then(|d| d.active_set()).expect("a result");
            assert_eq!((set.result.rows.len(), set.result.columns.len()), (10_000, 20));
            Arc::downgrade(&set.result)
        });
        let pane = cx.update(|_, cx| surface.read(cx).result_pane().clone());
        assert!(cx.update(|_, cx| pane.read(cx).grid_count()) >= 1, "the grid is mounted");
        assert!(weak.strong_count() >= 2, "the grid delegate shares the result");

        assert!(cx.update(|_, cx| surface.update(cx, |surface, cx| surface.clear_results(cx))));
        cx.run_until_parked();

        assert!(weak.upgrade().is_none(), "the cleared run still holds {} refs", weak.strong_count());
    }

    /// The Hide chevron collapses the result pane to the pill; the pill brings it back.
    #[gpui_kit::test]
    fn hide_and_show_results_in_the_surface(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(1280.), gpui_kit::px(800.)));
        run_sql(&surface, &mut cx, "select * from users", RunOptions::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("results-pane").is_some(), "a run opens the pane");
        assert!(cx.debug_bounds("result-show-pane").is_none());

        let pane = cx.update(|_, cx| surface.read(cx).result_pane().clone());
        cx.update(|_, cx| pane.update(cx, |pane, cx| pane.hide_pane(cx)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("results-pane").is_none(), "hidden");
        let pill = cx.debug_bounds("result-show-pane").expect("the show pill");

        cx.simulate_click(pill.center(), gpui_kit::Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("results-pane").is_some(), "shown again");
        assert!(cx.debug_bounds("result-show-pane").is_none());
    }

    /// `SqlEditorWorkspace.vue`: the result pane defaults to 32% of the editor+result area.
    #[gpui_kit::test]
    fn results_pane_defaults_to_32_percent(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(1280.), gpui_kit::px(800.)));
        assert!(cx.debug_bounds("results-pane").is_none(), "no output, no pane");
        run_sql(&surface, &mut cx, "select * from users", RunOptions::default());
        cx.run_until_parked();

        let editor = cx.debug_bounds("editor-pane").expect("editor pane").size.height;
        let results = cx.debug_bounds("results-pane").expect("results pane").size.height;
        let percent = f32::from(results) / f32::from(editor + results) * 100.;
        assert!((percent - RESULTS_PANE_PERCENT).abs() < 0.5, "results pane is {percent}%");
    }

    // ---- editor / results divider (FB7) ----

    /// A settings store over a fresh database in `dir`, installed as the global; `seed` is the saved
    /// `dbx-shared-results-pane-size` row of an earlier session.
    fn install_settings(
        cx: &mut VisualTestContext,
        dir: &tempfile::TempDir,
        seed: Option<serde_json::Value>,
    ) -> dbx_core::storage::Storage {
        let rt = crate::services::runtime().unwrap();
        let storage = rt.block_on(dbx_core::storage::Storage::open(&dir.path().join("settings.db"))).unwrap();
        if let Some(value) = seed {
            rt.block_on(storage.save_state(
                "ui:dbx-shared-results-pane-size",
                value.to_string().as_bytes(),
                "application/json",
            ))
            .unwrap();
        }
        let store = SettingsStore::open(storage.clone(), rt).expect("settings");
        cx.update(|_, cx| cx.set_global(store));
        storage
    }

    /// The result pane's share of editor + result, in percent, as laid out.
    fn rendered_percent(cx: &mut VisualTestContext) -> f32 {
        let editor = cx.debug_bounds("editor-pane").expect("editor pane").size.height;
        let results = cx.debug_bounds("results-pane").expect("results pane").size.height;
        f32::from(results) / f32::from(editor + results) * 100.
    }

    fn saved_percent(cx: &mut VisualTestContext) -> f32 {
        cx.update(|_, cx| cx.global::<SettingsStore>().get(SHARED_RESULTS_PANE_SIZE))
    }

    /// Mouse down on the divider, move to `dy` px below its middle, release.
    fn drag_divider(cx: &mut VisualTestContext, dy: f32) {
        let divider = cx.debug_bounds("results-divider").expect("divider");
        let from = divider.center();
        cx.simulate_mouse_down(from, MouseButton::Left, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        let to = gpui_kit::point(from.x, from.y + gpui_kit::px(dy));
        cx.simulate_mouse_move(to, MouseButton::Left, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        cx.simulate_mouse_up(to, MouseButton::Left, gpui_kit::Modifiers::none());
        cx.run_until_parked();
    }

    fn open_results(surface: &Entity<QuerySurface>, cx: &mut VisualTestContext) {
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(1280.), gpui_kit::px(800.)));
        run_sql(surface, cx, "select * from users", RunOptions::default());
        cx.run_until_parked();
    }

    /// `Splitpanes` divider: 3 px thick (the whole hit area, with its 1 px border) between the editor
    /// and the result pane, full width, directly under the editor.
    #[gpui_kit::test]
    fn divider_is_three_px_between_the_panes(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        open_results(&surface, &mut cx);

        let editor = cx.debug_bounds("editor-pane").unwrap();
        let divider = cx.debug_bounds("results-divider").expect("divider with results");
        let results = cx.debug_bounds("results-pane").unwrap();
        assert_eq!(f32::from(divider.size.height), crate::widgets::splitter::THICKNESS);
        assert_eq!(divider.size.width, editor.size.width);
        assert!((f32::from(divider.origin.y - editor.bottom())).abs() < 0.5, "under the editor");
        assert!((f32::from(results.origin.y - divider.bottom())).abs() < 0.5, "over the results");

        // The 3 px are the hit area: a press at 0.5 / 1.5 / 2.5 px starts a drag, 1 px outside does not.
        let top = f32::from(divider.origin.y);
        for (dy, hit) in [(-1., false), (0.5, true), (1.5, true), (2.5, true), (3.5, false)] {
            cx.update(|_, cx| {
                surface.update(cx, |surface, _| {
                    surface.splitter.end_drag();
                })
            });
            let at = gpui_kit::point(gpui_kit::px(300.), gpui_kit::px(top + dy));
            cx.simulate_mouse_down(at, MouseButton::Left, gpui_kit::Modifiers::none());
            cx.run_until_parked();
            let dragging = cx.update(|_, cx| surface.read(cx).splitter.is_dragging());
            assert_eq!(dragging, hit, "press {dy} px from the divider top");
            cx.simulate_mouse_up(at, MouseButton::Left, gpui_kit::Modifiers::none());
            cx.run_until_parked();
        }
    }

    /// Collapsed pane: the divider keeps its 3 px but is invisible and inert (`result-pane-collapsed`).
    #[gpui_kit::test]
    fn hidden_results_pane_keeps_an_inert_divider_slot(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(1280.), gpui_kit::px(800.)));
        assert!(cx.debug_bounds("results-divider").is_none(), "no output: no live divider");
        let editor = cx.debug_bounds("editor-pane").unwrap();
        run_sql(&surface, &mut cx, "select * from users", RunOptions::default());
        cx.run_until_parked();
        let with_results = cx.debug_bounds("results-divider").expect("divider");
        assert!(with_results.origin.y < editor.bottom(), "the editor shrank for the results");
        let pane = cx.update(|_, cx| surface.read(cx).result_pane().clone());
        cx.update(|_, cx| pane.update(cx, |pane, cx| pane.hide_pane(cx)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("results-pane").is_none(), "hidden");
        assert!(cx.debug_bounds("results-divider").is_none(), "the hidden slot takes no events");
        // The editor has the same height as before the first run: everything above the 3 px slot.
        let collapsed = cx.debug_bounds("editor-pane").unwrap();
        assert!(
            (f32::from(collapsed.size.height) - f32::from(editor.size.height)).abs() < 0.5,
            "{collapsed:?} vs {editor:?}"
        );
    }

    /// Dragging the divider up grows the result pane live, and the mouse up saves the size once.
    #[gpui_kit::test]
    fn dragging_the_divider_resizes_and_saves(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        install_settings(&mut cx, &dir, None);
        open_results(&surface, &mut cx);
        assert!((rendered_percent(&mut cx) - 32.).abs() < 0.5, "default 32 %");

        let divider = cx.debug_bounds("results-divider").unwrap();
        let from = divider.center();
        cx.simulate_mouse_down(from, MouseButton::Left, gpui_kit::Modifiers::none());
        cx.simulate_mouse_move(
            gpui_kit::point(from.x, from.y - gpui_kit::px(150.)),
            MouseButton::Left,
            gpui_kit::Modifiers::none(),
        );
        cx.run_until_parked();
        let live = rendered_percent(&mut cx);
        assert!(live > 40., "the pane grew while dragging: {live} %");
        assert_eq!(saved_percent(&mut cx), 32., "nothing is saved before the mouse up");

        cx.simulate_mouse_up(
            gpui_kit::point(from.x, from.y - gpui_kit::px(150.)),
            MouseButton::Left,
            gpui_kit::Modifiers::none(),
        );
        cx.run_until_parked();
        let after = rendered_percent(&mut cx);
        assert!((after - live).abs() < 0.5, "the size stays after the release: {live} -> {after}");
        assert!((saved_percent(&mut cx) - after).abs() < 0.5, "saved {} vs shown {after}", saved_percent(&mut cx));
        assert!(!cx.update(|_, cx| surface.read(cx).splitter.is_dragging()));
    }

    /// Dragging down shrinks the pane; the drag follows the pointer outside the surface too.
    #[gpui_kit::test]
    fn dragging_down_shrinks_the_result_pane(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        install_settings(&mut cx, &dir, None);
        open_results(&surface, &mut cx);
        drag_divider(&mut cx, 60.);
        let after = rendered_percent(&mut cx);
        assert!(after < 28. && after > 12., "{after} %");
    }

    /// 12 % at the bottom, 80 % at the top (`SHARED_RESULT_PANE_MIN_SIZE` / `MAX_SIZE`).
    #[gpui_kit::test]
    fn drag_clamps_to_12_and_80_percent(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        install_settings(&mut cx, &dir, None);
        open_results(&surface, &mut cx);

        drag_divider(&mut cx, -5000.);
        assert_eq!(saved_percent(&mut cx), RESULTS_PANE_MAX_PERCENT);
        let high = rendered_percent(&mut cx);
        assert!((high - 80.).abs() < 0.5, "{high} %");

        drag_divider(&mut cx, 5000.);
        assert_eq!(saved_percent(&mut cx), RESULTS_PANE_MIN_PERCENT);
        let low = rendered_percent(&mut cx);
        assert!((low - 12.).abs() < 0.5, "{low} %");
    }

    /// A press and release without a move is a click, not a resize: nothing is written.
    #[gpui_kit::test]
    fn clicking_the_divider_saves_nothing(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        install_settings(&mut cx, &dir, None);
        open_results(&surface, &mut cx);
        let at = cx.debug_bounds("results-divider").unwrap().center();
        cx.simulate_mouse_down(at, MouseButton::Left, gpui_kit::Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| cx.global::<SettingsStore>().raw("dbx-shared-results-pane-size").cloned()), None);
        assert!((rendered_percent(&mut cx) - 32.).abs() < 0.5);
    }

    /// Double click maximizes the pane the way `maximizePanes` does: 60 %, saved.
    #[gpui_kit::test]
    fn double_click_sets_sixty_percent(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        install_settings(&mut cx, &dir, None);
        open_results(&surface, &mut cx);
        let at = cx.debug_bounds("results-divider").unwrap().center();
        cx.simulate_event(gpui_kit::MouseDownEvent {
            position: at,
            modifiers: gpui_kit::Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        cx.run_until_parked();
        assert!((saved_percent(&mut cx) - 60.).abs() < 0.01);
        assert!((rendered_percent(&mut cx) - 60.).abs() < 0.5);
        assert!(!cx.update(|_, cx| surface.read(cx).splitter.is_dragging()));
    }

    /// The size survives a restart: the row is written (off the UI thread, by the store's writer task) and
    /// a store opened on the same database reads it back.
    #[gpui_kit::test]
    fn saved_size_round_trips_through_the_database(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        let storage = install_settings(&mut cx, &dir, None);
        open_results(&surface, &mut cx);
        drag_divider(&mut cx, -120.);
        let shown = saved_percent(&mut cx);
        assert!(shown > 40., "{shown}");

        cx.update(|_, cx| cx.global::<SettingsStore>().flush()).expect("flush");
        let rt = crate::services::runtime().unwrap();
        let reopened = SettingsStore::open(storage, rt).expect("reopen");
        assert!((reopened.get(SHARED_RESULTS_PANE_SIZE) - shown).abs() < 0.001);
    }

    /// A tab opened later takes the saved size (the Vue ref is shared by every tab); an invalid saved
    /// value falls back to 32 %.
    #[gpui_kit::test]
    fn new_tab_restores_the_saved_size(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        install_settings(&mut cx, &dir, Some(serde_json::json!(55.5)));
        open_results(&surface, &mut cx);
        assert!((rendered_percent(&mut cx) - 55.5).abs() < 0.5, "{} %", rendered_percent(&mut cx));
        assert!((cx.update(|_, cx| surface.read(cx).results_fraction(cx)) - 0.555).abs() < 0.001);
    }

    #[gpui_kit::test]
    fn out_of_range_saved_size_falls_back_to_default(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        install_settings(&mut cx, &dir, Some(serde_json::json!(95)));
        open_results(&surface, &mut cx);
        assert!((rendered_percent(&mut cx) - RESULTS_PANE_PERCENT).abs() < 0.5);
    }

    /// Arrow keys on the focused divider move it 5 % (`keyboardStep`) and save.
    #[gpui_kit::test]
    fn arrow_keys_on_the_divider_step_five_percent(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        install_settings(&mut cx, &dir, None);
        open_results(&surface, &mut cx);
        let focus = surface.read_with(&cx, |surface, _| surface.splitter.focus_handle().clone());
        cx.update(|window, cx| window.focus(&focus, cx));
        cx.simulate_keystrokes("up");
        cx.run_until_parked();
        assert!((saved_percent(&mut cx) - 37.).abs() < 0.01);
        cx.simulate_keystrokes("down down");
        cx.run_until_parked();
        assert!((saved_percent(&mut cx) - 27.).abs() < 0.01);
    }

    fn editor_is_focused(surface: &Entity<QuerySurface>, cx: &mut VisualTestContext) -> bool {
        let editor = surface.read_with(cx, |surface, cx| surface.editor().focus_handle(cx));
        cx.update(|window, _| editor.is_focused(window))
    }

    /// A drag that ends gives the focus back to the SQL editor (the press had put it on the divider),
    /// so the arrow keys no longer move the divider and `Cmd+Enter` runs. The same for a click and a
    /// double click.
    #[gpui_kit::test]
    fn drag_and_double_click_return_focus_to_the_editor(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        install_settings(&mut cx, &dir, None);
        open_results(&surface, &mut cx);
        let editor = surface.read_with(&cx, |surface, cx| surface.editor().focus_handle(cx));
        cx.update(|window, cx| window.focus(&editor, cx));

        drag_divider(&mut cx, -80.);
        cx.run_until_parked();
        assert!(editor_is_focused(&surface, &mut cx), "the editor has the focus after a drag");
        let saved = saved_percent(&mut cx);
        cx.simulate_keystrokes("up");
        cx.run_until_parked();
        assert_eq!(saved_percent(&mut cx), saved, "arrow keys no longer move the divider");

        let at = cx.debug_bounds("results-divider").unwrap().center();
        cx.simulate_mouse_down(at, MouseButton::Left, gpui_kit::Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        assert!(editor_is_focused(&surface, &mut cx), "a click gives the focus back too");

        let at = cx.debug_bounds("results-divider").unwrap().center();
        cx.simulate_event(gpui_kit::MouseDownEvent {
            position: at,
            modifiers: gpui_kit::Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        cx.run_until_parked();
        assert!(editor_is_focused(&surface, &mut cx), "a double click gives the focus back");
    }

    /// A divider focused on purpose (Tab, here `focus`) keeps the arrow keys until a drag happens.
    #[gpui_kit::test]
    fn divider_focused_on_purpose_keeps_its_arrow_keys(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        install_settings(&mut cx, &dir, None);
        open_results(&surface, &mut cx);
        let focus = surface.read_with(&cx, |surface, _| surface.splitter.focus_handle().clone());
        cx.update(|window, cx| window.focus(&focus, cx));
        cx.simulate_keystrokes("up");
        cx.run_until_parked();
        assert!((saved_percent(&mut cx) - 37.).abs() < 0.01);
        assert!(!editor_is_focused(&surface, &mut cx));
        cx.simulate_keystrokes("up");
        cx.run_until_parked();
        assert!((saved_percent(&mut cx) - 42.).abs() < 0.01, "still on the divider");
    }

    /// `executeSql` rebound to `Mod+Shift+Enter`: the old key no longer runs.
    #[gpui_kit::test]
    fn rebinding_execute_shortcut_takes_effect(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        let view = EditorSettingsView::from_stored(
            Some(&json!({ "shortcuts": { "executeSql": "Mod+Shift+Enter" } })),
            Platform::Mac,
        );
        cx.update(|_, cx| cx.set_global(view));
        cx.run_until_parked();
        let focus = surface.clone();
        cx.update(|window, cx| window.focus(&focus.read(cx).editor().focus_handle(cx), cx));

        cx.simulate_keystrokes("cmd-enter");
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(100));
        cx.run_until_parked();
        assert!(history(&surface, &mut cx).is_empty(), "the old key does nothing");

        press_run(&surface, &mut cx, "cmd-shift-enter", 1);
        assert_eq!(history(&surface, &mut cx).len(), 1);
    }

    fn users_count(surface: &Entity<QuerySurface>, cx: &mut VisualTestContext) -> usize {
        run_sql(surface, cx, "select * from users", RunOptions::default());
        cx.update(|_, cx| {
            surface.read(cx).results(cx).displayed().and_then(|d| d.active_set()).map_or(0, |set| set.result.rows.len())
        })
    }

    fn dialog_title(cx: &mut VisualTestContext) -> Option<String> {
        use crate::widgets::danger_confirm::DangerConfirmDialog;
        cx.update(|_, cx| {
            crate::connection_dialog::modal_queue::active_view::<DangerConfirmDialog>(cx)
                .map(|dialog| dialog.read(cx).title_text(cx).to_string())
        })
    }

    /// Plan `delete_asks_before_running`, through `run_sql`: nothing runs while the dialog is open;
    /// Confirm runs it (the queued dialog's answer reaches the guard).
    #[gpui_kit::test]
    fn delete_waits_for_the_guard_then_runs(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup_in(cx, &dir, true);
        let done = start_run(&surface, &mut cx, "delete from users");

        assert_eq!(dialog_title(&mut cx).as_deref(), Some("Dangerous Operation"));
        std::thread::sleep(Duration::from_millis(100));
        cx.run_until_parked();
        assert!(!done.get(), "the run waits for the answer");
        assert!(!cx.update(|_, cx| surface.read(cx).is_executing(cx)), "nothing was dispatched");
        assert!(history(&surface, &mut cx).is_empty(), "nothing ran while the dialog is open");

        crate::connection_dialog::modal_queue::test_support::click(&mut cx, "danger-confirm-confirm");
        wait_until(&mut cx, |_| done.get());
        cx.update(|_, cx| {
            let set = surface.read(cx).results(cx).displayed().and_then(|d| d.active_set()).expect("a result");
            assert_eq!(set.result.affected_rows, 3, "the confirmed delete ran");
        });
        assert_eq!(users_count(&surface, &mut cx), 0);
    }

    /// A grid refresh re-runs silently, as Vue does (`onReloadData` -> `executeTabSql`, owner
    /// decision 2026-11-11): the dangerous-SQL dialog asks on Run, not on Refresh.
    #[gpui_kit::test]
    fn refresh_of_a_guarded_statement_opens_no_dialog(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup_in(cx, &dir, true);
        let done = start_run(&surface, &mut cx, "delete from users");
        assert!(dialog_title(&mut cx).is_some(), "Run asks");
        crate::connection_dialog::modal_queue::test_support::click(&mut cx, "danger-confirm-confirm");
        wait_until(&mut cx, |_| done.get());

        let refreshed = Rc::new(Cell::new(false));
        let flag = refreshed.clone();
        cx.update(|_, cx| {
            let task = surface.update(cx, |surface, cx| surface.reload(cx));
            cx.spawn(async move |_| {
                task.await;
                flag.set(true);
            })
            .detach();
        });
        cx.run_until_parked();
        assert_eq!(dialog_title(&mut cx), None, "Refresh opens no dialog");
        wait_until(&mut cx, |_| refreshed.get());
        cx.update(|_, cx| {
            let set = surface.read(cx).results(cx).displayed().and_then(|d| d.active_set()).expect("a result");
            assert_eq!(set.result.affected_rows, 0, "the second delete ran without asking (the table was empty)");
        });
    }

    /// Cancel (and a window without a prompt layer, which fails closed) never runs the delete.
    #[gpui_kit::test]
    fn a_refused_delete_does_not_run(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup_in(cx, &dir, true);
        let done = start_run(&surface, &mut cx, "delete from users");
        assert!(dialog_title(&mut cx).is_some());
        crate::connection_dialog::modal_queue::test_support::click(&mut cx, "danger-confirm-cancel");
        wait_until(&mut cx, |_| done.get());
        assert!(history(&surface, &mut cx).is_empty());
        assert_eq!(users_count(&surface, &mut cx), 3);
    }

    #[gpui_kit::test]
    fn delete_without_a_dialog_layer_is_blocked(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        run_sql(&surface, &mut cx, "delete from users", RunOptions::default());
        assert!(history(&surface, &mut cx).is_empty(), "the guard failed closed");
        assert_eq!(users_count(&surface, &mut cx), 3);
    }

    /// The production confirm judged the target the tab had when Run was pressed: when the target
    /// moves while the dialog is open, the confirmed SQL does not run anywhere.
    #[gpui_kit::test]
    fn a_production_confirm_does_not_follow_a_target_change(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup_in(cx, &dir, true);
        cx.update(|_, cx| {
            surface.update(cx, |surface, cx| {
                let mut production = fixture_connection(&surface.target.connection_id).expect("config");
                production.is_production = true;
                surface.set_connection(Some(production), cx);
            })
        });
        let done = start_run(&surface, &mut cx, "update users set name = 'x'");
        assert_eq!(dialog_title(&mut cx).as_deref(), Some("Confirm production write"));

        cx.update(|_, cx| surface.update(cx, |surface, cx| surface.update_database("other".into(), cx)));
        crate::connection_dialog::modal_queue::test_support::click(&mut cx, "danger-confirm-confirm");
        wait_until(&mut cx, |_| done.get());

        assert!(history(&surface, &mut cx).is_empty(), "nothing ran");
        assert!(!cx.update(|_, cx| surface.read(cx).is_executing(cx)));
    }

    /// `updateSchema` / `updateDatabase` / `updateConnection` (`QS:4461-4535`): the open
    /// transaction is rolled back and forgotten (the next statement cannot run in the old target's
    /// transaction), and a database or connection change clears the result.
    #[gpui_kit::test]
    fn changing_the_target_rolls_back_and_clears(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        run_sql(&surface, &mut cx, "select * from users", RunOptions::default());
        let open_transaction = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                surface.update(cx, |surface, cx| {
                    surface.update_run_state(
                        |state| {
                            state.auto_commit = false;
                            state.txn_session = Some("open-txn".into());
                            state.txn_auto_rolled_back = true;
                        },
                        cx,
                    )
                })
            })
        };
        let state = |cx: &mut VisualTestContext| cx.update(|_, cx| surface.read(cx).run_state().clone());
        let displayed =
            |cx: &mut VisualTestContext| cx.update(|_, cx| surface.read(cx).results(cx).displayed().is_some());

        open_transaction(&mut cx);
        cx.update(|_, cx| surface.update(cx, |surface, cx| surface.update_schema(Some("aux".into()), cx)));
        let after_schema = state(&mut cx);
        assert_eq!((after_schema.txn_session, after_schema.txn_auto_rolled_back), (None, false));
        assert!(!after_schema.auto_commit, "a schema change keeps the transaction mode");
        assert!(displayed(&mut cx), "a schema change on SQLite keeps the result");

        open_transaction(&mut cx);
        cx.update(|_, cx| surface.update(cx, |surface, cx| surface.update_database("other".into(), cx)));
        let after_database = state(&mut cx);
        assert_eq!(after_database.txn_session, None, "the old database's transaction is gone");
        assert!(!after_database.auto_commit);
        assert!(!displayed(&mut cx), "clearResultPayload");
        assert!(cx.update(|_, cx| surface.read(cx).results(cx).last_executed_sql().is_none()));

        open_transaction(&mut cx);
        cx.update(|_, cx| {
            surface.update(cx, |surface, cx| {
                let target = QueryTarget {
                    connection_id: "other-conn".into(),
                    database: "main".into(),
                    schema: None,
                    catalog: None,
                };
                surface.change_connection(target, fixture_connection("other-conn"), cx)
            })
        });
        let after_connection = state(&mut cx);
        assert_eq!(after_connection.txn_session, None);
        assert!(after_connection.auto_commit, "updateConnection resets autoCommit");
        cx.run_until_parked();
    }

    /// A late answer (its execution is no longer the tab's) must not overwrite the newer run's
    /// transaction fields; a transaction it began is rolled back, not adopted.
    #[gpui_kit::test]
    fn a_late_answer_keeps_the_newer_transaction_state(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        cx.update(|_, cx| {
            surface.update(cx, |surface, cx| {
                surface.update_run_state(
                    |state| {
                        state.auto_commit = false;
                        state.txn_session = Some("newer".into());
                    },
                    cx,
                );
                let old = surface
                    .model
                    .update(cx, |model, cx| model.update_results(cx, |results| results.begin("select 1", false, None)));
                // The newer run is the one the tab waits for now.
                let _newer = surface
                    .model
                    .update(cx, |model, cx| model.update_results(cx, |results| results.begin("select 2", false, None)));
                let context = RunContext {
                    ticket: old,
                    sql: "select 1".into(),
                    started: Instant::now(),
                    target: surface.target.clone(),
                    connection: surface.connection.clone(),
                    effective: "sqlite".into(),
                    statement_count: 1,
                    refresh: false,
                    resume: false,
                    result_base_sql: None,
                };
                let late = ExecuteResponse {
                    outcome: Ok(Vec::new()),
                    page: Default::default(),
                    txn_session: Some("late".into()),
                    txn_auto_rolled_back: true,
                    forced_auto_commit: true,
                    refresh: MetadataRefresh::None,
                    elapsed_ms: 1,
                    dispatched: true,
                    missing_database: false,
                    frontend_timeout_secs: None,
                    displayed_affected_rows: None,
                    exact_total: None,
                    sources: SourceAnnotations::default(),
                    final_database: None,
                    redis_invalidated_dbs: Vec::new(),
                };
                surface.finish_run(context, late, cx);
            })
        });
        let state = cx.update(|_, cx| surface.read(cx).run_state().clone());
        assert_eq!(state.txn_session.as_deref(), Some("newer"));
        assert!(!state.auto_commit && !state.txn_auto_rolled_back);
        cx.run_until_parked();
    }

    #[test]
    fn batch_has_one_running_item_then_pending_ones() {
        let statements = rules::statement_ranges("select 1; select 2", None);
        let batch = batch_for(&statements, "sqlite", Some(10), true).expect("a batch");
        assert_eq!((batch.total, batch.completed, batch.continue_on_error), (2, 0, true));
        assert_eq!(batch.items[0].status, BatchStatus::Running);
        assert_eq!(batch.items[1].status, BatchStatus::Pending);
        assert_eq!(batch.items[0].from, 10);
        // SQL Server batches are not streamed: several statements get no batch, one does.
        assert!(batch_for(&statements, "sqlserver", None, false).is_none());
        assert!(batch_for(&statements[..1], "sqlserver", None, false).is_some());
        assert!(batch_for(&[], "sqlite", None, false).is_none());
    }

    /// P5.4 Task 3: a Redis tab's editor gets the production Redis source (connection, database, backend from the
    /// `Services` global) when its connection is set, a tab on another family none; moving the target keeps it.
    #[gpui_kit::test]
    fn a_redis_tab_gives_its_editor_a_redis_source(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        // `setup_cached` sets the `Services` global, as `main.rs` does.
        let (surface, mut cx, _storage) = setup_cached(cx, &dir);
        let editor = cx.update(|_, cx| surface.read(cx).editor.clone());
        let source = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| editor.read(cx).redis_source().map(|s| (s.connection_id.clone(), s.database.clone())))
        };
        assert!(source(&mut cx).is_none(), "the fixture connection is not Redis");
        let id = cx.update(|_, cx| surface.read(cx).target.connection_id.clone());
        cx.update(|_, cx| {
            surface.update(cx, |surface, cx| {
                let mut redis = fixture_connection(&surface.target.connection_id).expect("config");
                redis.db_type = dbx_core::models::connection::DatabaseType::Redis;
                surface.set_connection(Some(redis), cx);
            })
        });
        let database = cx.update(|_, cx| surface.read(cx).target.database.clone());
        assert_eq!(source(&mut cx), Some((id.clone(), database)));
        // A database change moves the source with the target.
        cx.update(|_, cx| surface.update(cx, |surface, cx| surface.update_database("5".into(), cx)));
        assert_eq!(source(&mut cx), Some((id, "5".to_string())));
        // Back to a SQL connection: no source.
        cx.update(|_, cx| {
            surface.update(cx, |surface, cx| {
                let sql = fixture_connection(&surface.target.connection_id).expect("config");
                surface.set_connection(Some(sql), cx);
            })
        });
        assert!(source(&mut cx).is_none());
    }

    // ---- result runtime cache (P2.7 Task 7) ----

    /// A fixture surface with the app's storage in `dir`, so the result cache is on.
    fn setup_cached(
        cx: &mut TestAppContext,
        dir: &tempfile::TempDir,
    ) -> (Entity<QuerySurface>, VisualTestContext, dbx_core::storage::Storage) {
        let (surface, mut cx) = setup(cx, dir);
        let services =
            crate::services::open(crate::app_paths::AppPaths::at(dir.path().join("cache-data"))).expect("services");
        let storage = services.storage.clone();
        cx.update(|_, cx| cx.set_global(services));
        (surface, cx, storage)
    }

    /// Auto-keep on, then three runs: Runs 1 and 2 leave memory.
    fn three_kept_runs(surface: &Entity<QuerySurface>, cx: &mut VisualTestContext) {
        let pane = cx.update(|_, cx| surface.read(cx).result_pane().clone());
        cx.update(|_, cx| pane.update(cx, |pane, cx| pane.toggle_auto_keep(cx)));
        for n in 1..=3 {
            run_sql(surface, cx, &format!("select {n} as n"), RunOptions::default());
        }
    }

    fn run_states(
        surface: &Entity<QuerySurface>,
        cx: &mut VisualTestContext,
    ) -> Vec<(bool, Option<crate::query::results::ResultCacheState>)> {
        cx.update(|_, cx| surface.read(cx).results(cx).runs().iter().map(|run| (run.loaded, run.cache.state)).collect())
    }

    fn row_keys(storage: &dbx_core::storage::Storage) -> Vec<String> {
        block(storage.list_tab_runtime_cache_metadata()).unwrap().into_iter().map(|row| row.key).collect()
    }

    /// `evictInactiveResultRunPayloads` (`QS:1873-1890`): with auto-keep, after Run 3 the payloads of Runs 1
    /// and 2 are on disk only (state `Disk`); selecting Run 1 reads it back and evicts Run 3 in turn.
    #[gpui_kit::test]
    fn inactive_runs_evicted_after_capture(cx: &mut TestAppContext) {
        use crate::query::results::ResultCacheState as S;
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx, storage) = setup_cached(cx, &dir);
        three_kept_runs(&surface, &mut cx);
        wait_until(&mut cx, |cx| {
            run_states(&surface, cx) == vec![(false, Some(S::Disk)), (false, Some(S::Disk)), (true, Some(S::Memory))]
        });
        let (tab_id, uids) = cx.update(|_, cx| {
            let surface = surface.read(cx);
            (
                surface.tab_id().to_string(),
                surface.results(cx).runs().iter().map(|run| run.uid.clone()).collect::<Vec<_>>(),
            )
        });
        let keys = row_keys(&storage);
        for uid in &uids {
            assert!(keys.contains(&run_cache_key(&tab_id, uid)), "row of run {uid} in {keys:?}");
        }

        let (pane, run_1) = cx.update(|_, cx| {
            let surface = surface.read(cx);
            (surface.result_pane().clone(), surface.results(cx).runs()[0].id)
        });
        cx.update(|_, cx| pane.update(cx, |pane, cx| pane.select_run(run_1, cx)));
        wait_until(&mut cx, |cx| {
            cx.update(|_, cx| surface.read(cx).results(cx).displayed().is_some_and(|d| first_cell_text(d) == "1"))
        });
        assert_eq!(cx.update(|_, cx| surface.read(cx).results(cx).active_run()), Some(run_1));
        wait_until(&mut cx, |cx| {
            run_states(&surface, cx) == vec![(true, Some(S::Memory)), (false, Some(S::Disk)), (false, Some(S::Disk))]
        });
    }

    fn first_cell_text(displayed: &crate::query::results::Displayed) -> String {
        displayed
            .active_set()
            .and_then(|set| set.result.rows.value(0, 0))
            .map(|value| value.to_string())
            .unwrap_or_default()
    }

    /// Review Focus 3: the active run keeps its payload whatever happens to the others, and its row holds it
    /// too (`persistResultRun` on capture).
    #[gpui_kit::test]
    fn active_run_never_evicted(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx, storage) = setup_cached(cx, &dir);
        three_kept_runs(&surface, &mut cx);
        wait_until(&mut cx, |cx| run_states(&surface, cx).iter().filter(|(loaded, _)| *loaded).count() == 1);
        for _ in 0..5 {
            cx.run_until_parked();
        }
        cx.update(|_, cx| {
            let results = surface.read(cx).results(cx);
            let active = results.active_loaded_run().expect("the active run keeps its payload");
            assert_eq!(Some(active.id), results.active_run());
            assert!(results.displayed().is_some());
            let key = active.cache.key.clone().expect("the active run has its row");
            assert!(row_keys(&storage).contains(&key));
        });
    }

    /// `evictCachedResult` keeps the only copy when the write fails (`QS:2159-2160`); so does the run
    /// eviction: every run keeps its payload.
    #[gpui_kit::test]
    fn failed_write_keeps_payload_in_memory(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx, _storage) = setup_cached(cx, &dir);
        let tab_id = cx.update(|_, cx| surface.read(cx).tab_id().to_string());
        crate::tabs::result_cache_service::fail_writes_with_prefix(&format!("tab:{tab_id}:"));
        three_kept_runs(&surface, &mut cx);
        wait_until(&mut cx, |cx| cx.update(|_, cx| surface.read(cx).cache.evicting.is_empty()));
        for _ in 0..5 {
            cx.run_until_parked();
        }
        assert!(run_states(&surface, &mut cx).iter().all(|(loaded, _)| *loaded), "a run lost its only copy");
        // The tab-level eviction keeps it too.
        let task = cx.update(|_, cx| surface.update(cx, |surface, cx| surface.evict_cached_result(cx)));
        let evicted = cx.foreground_executor().block_test(task);
        assert!(!evicted);
        assert!(cx.update(|_, cx| surface.read(cx).results(cx).displayed().is_some()));
    }

    /// `canEvict()` after the write (`QS:2151-2160`): a tab that came to the front while its result was being
    /// written keeps it; the same tab in the background loses it, and reads it back when it comes to the front.
    #[gpui_kit::test]
    fn tab_changed_during_write_keeps_payload(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx, _storage) = setup_cached(cx, &dir);
        run_sql(&surface, &mut cx, "select 42 as answer", RunOptions::default());
        let task = cx.update(|_, cx| {
            surface.update(cx, |surface, cx| {
                let task = surface.evict_cached_result(cx);
                // The tab comes to the front before the write lands.
                surface.cache.front = true;
                task
            })
        });
        assert!(!cx.foreground_executor().block_test(task));
        assert!(cx.update(|_, cx| surface.read(cx).results(cx).displayed().is_some()));

        cx.update(|_, cx| surface.update(cx, |surface, _| surface.cache.front = false));
        let task = cx.update(|_, cx| surface.update(cx, |surface, cx| surface.evict_cached_result(cx)));
        assert!(cx.foreground_executor().block_test(task));
        cx.update(|_, cx| {
            let results = surface.read(cx).results(cx);
            assert!(results.displayed().is_none());
            assert!(results.tab_cache().evicted);
            assert!(results.has_query_output(), "an evicted result still shows the pane");
        });
        cx.update(|_, cx| surface.update(cx, |surface, cx| surface.set_front(true, cx)));
        wait_until(&mut cx, |cx| {
            cx.update(|_, cx| surface.read(cx).results(cx).displayed().is_some_and(|d| first_cell_text(d) == "42"))
        });
        assert!(!cx.update(|_, cx| surface.read(cx).results(cx).tab_cache().evicted));
    }

    /// Closing the tab frees every payload now and deletes its rows.
    #[gpui_kit::test]
    fn closing_frees_payloads_and_rows(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx, storage) = setup_cached(cx, &dir);
        three_kept_runs(&surface, &mut cx);
        wait_until(&mut cx, |cx| run_states(&surface, cx).iter().filter(|(loaded, _)| !*loaded).count() == 2);
        let weak = cx.update(|_, cx| {
            let results = surface.read(cx).results(cx);
            results.displayed_results().iter().map(Arc::downgrade).collect::<Vec<_>>()
        });
        cx.update(|_, cx| surface.update(cx, |surface, cx| surface.discard_results_for_close(cx)));
        cx.run_until_parked();
        assert!(weak.iter().all(|result| result.upgrade().is_none()), "a closed tab still holds its rows");
        wait_until(&mut cx, |_| row_keys(&storage).is_empty());
    }

    // ---- P2.8 Task 8: parameters, picker, statement UI, recovery, Preview changes, context menu ----

    use crate::query::parameter_dialog::{active_dialog, ParameterDialog};
    use crate::sql::parameters::ParamKind;

    fn set_settings(cx: &mut VisualTestContext, stored: serde_json::Value) {
        let mut view = EditorSettingsView::from_stored(Some(&stored), Platform::Mac);
        view.set_confirm_dangerous_sql_execution(false);
        cx.update(|_, cx| cx.set_global(view));
        cx.run_until_parked();
    }

    fn dialog(cx: &mut VisualTestContext) -> Option<Entity<ParameterDialog>> {
        cx.update(|_, cx| active_dialog(cx))
    }

    fn wait_dialog(cx: &mut VisualTestContext) -> Entity<ParameterDialog> {
        wait_until(cx, |cx| dialog(cx).is_some());
        dialog(cx).expect("the parameter dialog")
    }

    fn first_cell(surface: &Entity<QuerySurface>, cx: &mut VisualTestContext) -> Option<serde_json::Value> {
        cx.update(|_, cx| {
            surface
                .read(cx)
                .results(cx)
                .displayed()
                .and_then(|d| d.active_set())
                .and_then(|set| set.result.rows.value(0, 0))
        })
    }

    fn executed(surface: &Entity<QuerySurface>, cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|_, cx| surface.read(cx).results(cx).last_executed_sql().map(str::to_string))
    }

    /// Cmd+Enter on `text` with the caret at `caret`, then waits for the run (or the dialog).
    fn press_execute(surface: &Entity<QuerySurface>, cx: &mut VisualTestContext, text: &str, caret: usize) {
        set_text(surface, cx, text, caret..caret);
        cx.simulate_keystrokes("cmd-enter");
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn dialog_opens_for_named_parameter(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup_in(cx, &dir, true);
        press_execute(&surface, &mut cx, "select * from users where id = :id", 0);
        let dialog = wait_dialog(&mut cx);
        cx.update(|_, cx| {
            let model = dialog.read(cx).model();
            assert_eq!(model.request.parameters.len(), 1);
            assert_eq!(model.request.parameters[0].key, "id");
            assert_eq!(model.request.database_type.as_deref(), Some("sqlite"));
        });
        assert!(history(&surface, &mut cx).is_empty(), "nothing runs while the dialog is open");
    }

    #[gpui_kit::test]
    fn dialog_preview_equals_executed_sql(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup_in(cx, &dir, true);
        press_execute(&surface, &mut cx, "select name from users where id = :id", 0);
        let dialog = wait_dialog(&mut cx);
        cx.update(|window, cx| {
            dialog.update(cx, |dialog, cx| {
                dialog.set_kind("id", ParamKind::Number, window, cx);
                dialog.set_value("id", "2", window, cx);
            })
        });
        let preview = cx.update(|_, cx| dialog.read(cx).model().resolved_sql());
        assert_eq!(preview, "select name from users where id = 2");
        crate::connection_dialog::modal_queue::test_support::click(&mut cx, "sql-parameters-execute");
        wait_until(&mut cx, |cx| history(&surface, cx).len() == 1);
        assert_eq!(executed(&surface, &mut cx).as_deref(), Some(preview.as_str()), "Execute runs the preview");
    }

    #[gpui_kit::test]
    fn ignore_runs_raw_sql(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup_in(cx, &dir, true);
        // SQLite binds `?` / `:name` itself: Ignore sends the placeholder untouched.
        press_execute(&surface, &mut cx, "select :x as v", 0);
        wait_dialog(&mut cx);
        crate::connection_dialog::modal_queue::test_support::click(&mut cx, "sql-parameters-ignore");
        wait_until(&mut cx, |cx| history(&surface, cx).len() == 1);
        assert_eq!(executed(&surface, &mut cx).as_deref(), Some("select :x as v"));
    }

    #[gpui_kit::test]
    fn use_raw_for_all(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup_in(cx, &dir, true);
        press_execute(&surface, &mut cx, "select :a + :b as v", 0);
        let dialog = wait_dialog(&mut cx);
        cx.update(|window, cx| {
            dialog.update(cx, |dialog, cx| {
                dialog.set_value("a", "1", window, cx);
                dialog.set_value("b", "2", window, cx);
            })
        });
        crate::connection_dialog::modal_queue::test_support::click(&mut cx, "sql-parameters-use-raw-all");
        cx.update(|_, cx| {
            let model = dialog.read(cx).model();
            assert!(model.values.iter().all(|(_, value)| value.kind == ParamKind::Raw));
            assert_eq!(model.resolved_sql(), "select 1 + 2 as v");
        });
        crate::connection_dialog::modal_queue::test_support::click(&mut cx, "sql-parameters-execute");
        wait_until(&mut cx, |cx| history(&surface, cx).len() == 1);
        assert_eq!(first_cell(&surface, &mut cx), Some(json!(3)));
    }

    #[gpui_kit::test]
    fn set_variable_expands_before_run(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup_in(cx, &dir, true);
        let text = "@set uid = 2;\nselect name from users where id = @uid";
        set_text(&surface, &mut cx, text, 0..text.len());
        cx.simulate_keystrokes("cmd-enter");
        wait_until(&mut cx, |cx| history(&surface, cx).len() == 1);
        assert!(dialog(&mut cx).is_none(), "an expanded variable opens no dialog");
        assert_eq!(executed(&surface, &mut cx).as_deref(), Some("select name from users where id = 2"));
    }

    #[gpui_kit::test]
    fn substitution_disabled_globally_skips_dialog(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup_in(cx, &dir, true);
        set_settings(&mut cx, json!({ "sqlVariableSubstitutionEnabled": false }));
        press_execute(&surface, &mut cx, "select :x as v", 0);
        wait_until(&mut cx, |cx| history(&surface, cx).len() == 1);
        assert!(dialog(&mut cx).is_none());
        assert_eq!(executed(&surface, &mut cx).as_deref(), Some("select :x as v"));
    }

    #[gpui_kit::test]
    fn target_picker_when_setting_on(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup_in(cx, &dir, true);
        set_settings(&mut cx, json!({ "showExecutionTargetPicker": true }));
        set_text(&surface, &mut cx, "select 1 as a;\nselect 2 as b;", 2..2);
        // The keyboard never opens it (`bypassPicker`).
        cx.update(|window, cx| surface.update(cx, |surface, cx| surface.run_with_picker(window, cx)));
        cx.run_until_parked();
        let picker = cx.update(|_, cx| surface.read(cx).target_picker().cloned()).expect("the picker opens");
        let (count, preview) = cx.update(|_, cx| {
            (picker.read(cx).candidates().len(), surface.read(cx).editor().read(cx).execution_preview_range())
        });
        assert!(count >= 2);
        assert!(preview.is_some(), "the first candidate is previewed");
        cx.simulate_keystrokes("down");
        cx.simulate_keystrokes("enter");
        wait_until(&mut cx, |cx| history(&surface, cx).len() == 1);
        assert!(cx.update(|_, cx| surface.read(cx).target_picker().is_none()));
        assert!(cx.update(|_, cx| surface.read(cx).editor().read(cx).execution_preview_range().is_none()));
    }

    #[gpui_kit::test]
    fn run_button_runs_its_statement(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        let text = "select 1 as a;\nselect 2 as b;";
        set_text(&surface, &mut cx, text, 0..0);
        // The index of the empty initial text exists already: wait for the split of the new text.
        wait_until(&mut cx, |cx| {
            cx.update(|_, cx| !surface.read(cx).editor().read(cx).run_button_statements(cx).is_empty())
        });
        let line = text.find('\n').unwrap() + 1;
        cx.update(|_, cx| {
            let editor = surface.read(cx).editor().clone();
            let statements = editor.read(cx).run_button_statements(cx);
            assert!(statements.iter().any(|(start, _)| *start == line), "a button on the second statement");
            editor.update(cx, |editor, cx| editor.run_statement_from_gutter(line, cx));
        });
        wait_until(&mut cx, |cx| history(&surface, cx).len() == 1);
        assert_eq!(first_column(&surface, &mut cx).as_deref(), Some("b"));
    }

    #[gpui_kit::test]
    fn frame_follows_cursor_and_setting(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        let text = "select 1;\nselect 2;";
        set_text(&surface, &mut cx, text, 12..12);
        // The index of the empty initial text exists already: wait for the split of the new text.
        wait_until(&mut cx, |cx| {
            cx.update(|_, cx| surface.read(cx).editor().read(cx).current_statement_frame(cx).is_some())
        });
        let frame = cx.update(|_, cx| surface.read(cx).editor().read(cx).current_statement_frame(cx));
        assert_eq!(frame, Some(10..19), "the second statement and its `;`");
        set_text(&surface, &mut cx, text, 0..3);
        assert_eq!(
            cx.update(|_, cx| surface.read(cx).editor().read(cx).current_statement_frame(cx)),
            None,
            "a selection hides it"
        );
        set_settings(&mut cx, json!({ "showCurrentStatementFrame": false }));
        set_text(&surface, &mut cx, text, 2..2);
        assert_eq!(cx.update(|_, cx| surface.read(cx).editor().read(cx).current_statement_frame(cx)), None);
    }

    #[gpui_kit::test]
    fn chip_click_previews_range(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        set_text(&surface, &mut cx, "select 1 as a; select 2 as b", 0..0);
        cx.update(|window, cx| {
            let pane = surface.read(cx).result_pane().clone();
            let _ = window;
            pane.update(cx, |_, cx| cx.emit(ResultPaneEvent::PreviewStatement(Some((15, 28)))));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let editor = surface.read(cx).editor().read(cx);
            assert_eq!(editor.result_source_range(), Some(15..28));
            assert_eq!(editor.selection(cx), 15..15, "the caret moves to the statement");
        });
    }

    #[gpui_kit::test]
    fn summary_double_click_focuses_statement(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        set_text(&surface, &mut cx, "select 1 as a; select 2 as b", 0..0);
        cx.update(|_, cx| {
            let pane = surface.read(cx).result_pane().clone();
            pane.update(cx, |_, cx| cx.emit(ResultPaneEvent::FocusStatement { from: 15, to: 28 }));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let editor = surface.read(cx).editor().read(cx);
            assert_eq!(editor.selection(cx), 15..28, "the statement is selected");
            assert_eq!(editor.result_source_range(), Some(15..28));
        });
    }

    /// SQLite reports a legacy backend error, which Vue does not offer recovery for; a server reports
    /// the failed statement as a native SQL error (`DBX-JDBC-4001`, category `sql`), which does
    /// (`batchSqlRecovery.ts:10-13`). The category is stood in for the second statement.
    fn mark_sql_error(surface: &Entity<QuerySurface>, cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            let model = surface.read(cx).result_model().clone();
            model.update(cx, |model, cx| model.update_results(cx, |results| results.mark_batch_item_sql_error(1)));
        });
    }

    #[gpui_kit::test]
    fn recovery_retry_skip_skip_all(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        let sql = "select 1 as a; select * from missing_table; select 3 as c; select 4 as d";
        run_sql(&surface, &mut cx, sql, RunOptions::default());
        mark_sql_error(&surface, &mut cx);
        let recovery = cx.update(|_, cx| surface.read(cx).result_model().read(cx).recovery());
        // A recoverable failure is a `DBX-JDBC-4001` / `diagnostics.category: sql` error.
        let recovery = recovery.expect("the Retry / Skip / Skip all bar shows for a native SQL error");
        assert_eq!(recovery.failed_statement_index, 1);

        // Skip: statement 3 on, the first result kept.
        cx.update(|_, cx| surface.update(cx, |surface, cx| surface.recover_batch(RecoveryAction::Skip, cx)));
        wait_until(&mut cx, |cx| !cx.update(|_, cx| surface.read(cx).is_executing(cx)));
        cx.update(|_, cx| {
            let displayed = surface.read(cx).results(cx).displayed().expect("a result");
            let indexes: Vec<_> = displayed.sets.iter().map(|set| set.statement_index).collect();
            assert!(indexes.contains(&Some(2)) && indexes.contains(&Some(3)), "{indexes:?}");
        });

        // Stop dismisses the bar.
        run_sql(&surface, &mut cx, sql, RunOptions::default());
        mark_sql_error(&surface, &mut cx);
        cx.update(|_, cx| surface.update(cx, |surface, cx| surface.recover_batch(RecoveryAction::Stop, cx)));
        assert!(cx.update(|_, cx| surface.read(cx).result_model().read(cx).recovery()).is_none());

        // Retry runs the failed statement again (it fails again); Skip all continues past errors.
        run_sql(&surface, &mut cx, sql, RunOptions::default());
        mark_sql_error(&surface, &mut cx);
        cx.update(|_, cx| surface.update(cx, |surface, cx| surface.recover_batch(RecoveryAction::SkipAll, cx)));
        wait_until(&mut cx, |cx| !cx.update(|_, cx| surface.read(cx).is_executing(cx)));
        cx.update(|_, cx| {
            let batch = surface.read(cx).results(cx).batch().cloned().expect("the batch");
            assert!(batch.items[2..].iter().all(|item| item.status == BatchStatus::Success));
        });
    }

    #[gpui_kit::test]
    fn preview_changes_runs_select_in_new_result(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        set_text(&surface, &mut cx, "update users set name = 'x' where id = 1", 3..3);
        cx.update(|window, cx| surface.update(cx, |surface, cx| surface.request_preview_changes(None, window, cx)));
        wait_until(&mut cx, |cx| history(&surface, cx).len() == 1);
        let sql = executed(&surface, &mut cx).unwrap_or_default();
        assert!(sql.starts_with("/* "), "the preview comment: {sql}");
        assert!(sql.to_lowercase().contains("select"), "a read-only select: {sql}");
        assert_eq!(users_count(&surface, &mut cx), 3, "nothing was written");
    }

    #[gpui_kit::test]
    fn preview_changes_no_statement_toasts(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        set_text(&surface, &mut cx, "select 1", 0..0);
        cx.update(|window, cx| surface.update(cx, |surface, cx| surface.request_preview_changes(None, window, cx)));
        cx.run_until_parked();
        let message = cx.update(|_, cx| Toast::message(cx));
        assert_eq!(
            message.as_deref(),
            Some("Select or place the cursor on an UPDATE / INSERT / DELETE statement to preview its changes.")
        );
        assert_eq!(PREVIEW_NO_STATEMENT_TOAST, Duration::from_millis(3_000));
    }

    #[gpui_kit::test]
    fn context_menu_items_match_vue_order(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        set_text(&surface, &mut cx, "select * from users", 0..6);
        cx.update(|window, cx| {
            let editor = surface.read(cx).editor().clone();
            editor.update(cx, |editor, cx| {
                editor.open_context_menu(gpui_kit::point(gpui_kit::px(40.), gpui_kit::px(40.)), window, cx)
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let editor = surface.read(cx).editor().read(cx);
            assert!(editor.context_menu_open(cx));
            let snapshot = editor.context_menu_snapshot().expect("the snapshot");
            assert_eq!(snapshot.selected, "select");
            assert_eq!(snapshot.executable, "select");
        });
    }

    #[gpui_kit::test]
    fn context_execute_runs_selection(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        let text = "select 1 as a;\nselect 2 as b;";
        set_text(&surface, &mut cx, text, 15..text.len());
        cx.update(|_, cx| {
            let editor = surface.read(cx).editor().clone();
            editor.update(cx, |_, cx| cx.emit(crate::editor::context_menu::EditorContextRequest::Execute));
        });
        wait_until(&mut cx, |cx| history(&surface, cx).len() == 1);
        assert_eq!(executed(&surface, &mut cx).as_deref(), Some("select 2 as b;"));
        assert_eq!(first_column(&surface, &mut cx).as_deref(), Some("b"));
    }
    /// `editor_context_export_registers_task` (`QS:7979-7995`): the editor's Export registers a
    /// background task when the file is chosen, follows it to Done, and drops the cancel handler.
    #[gpui_kit::test]
    fn editor_context_export_registers_task(cx: &mut TestAppContext) {
        use crate::tasks::model::{TaskKind, TaskStatus};

        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        cx.update(|_, cx| crate::tasks::install(cx));
        let tracker = cx.update(|_, cx| crate::tasks::tracker(cx).expect("tracker"));
        let target = dir.path().join("users-export.csv");
        let chosen = target.clone();
        cx.update(|window, cx| {
            surface.update(cx, |surface, cx| {
                surface.export_query("SELECT * FROM users;".into(), QueryExportFormat::Csv, window, cx)
            })
        });
        assert!(cx.did_prompt_for_new_path(), "the save panel opens first");
        cx.simulate_new_path_selection(move |_| Some(chosen.clone()));
        let watched = tracker.clone();
        wait_until(&mut cx, |cx| cx.update(|_, cx| !watched.read(cx).model.tasks().is_empty()));
        cx.update(|_, cx| {
            let view = tracker.read(cx);
            let task = &view.model.tasks()[0];
            assert_eq!(task.kind, TaskKind::TableExport);
            assert_eq!(
                (task.label.as_str(), task.format.as_str(), task.file_path.as_str()),
                ("Query Result", "csv", &*target.to_string_lossy())
            );
        });
        let watched = tracker.clone();
        wait_until(&mut cx, |cx| {
            cx.update(|_, cx| {
                watched.read(cx).model.tasks().first().is_some_and(|task| task.status == TaskStatus::Done)
            })
        });
        cx.update(|_, cx| {
            let view = tracker.read(cx);
            let id = view.model.tasks()[0].id.clone();
            assert!(!view.has_cancel_handler(&id), "unregistered at the terminal event");
        });
        assert!(target.exists(), "the file was written");
    }
}
