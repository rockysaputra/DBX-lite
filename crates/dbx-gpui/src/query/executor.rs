//! The execution service of a query tab: ensure the connection, plan the first page, run the
//! batch (with progress), cancel, manual transactions, the history row and the metadata refresh
//! scope. No UI and no result model: the surface applies the response to `QueryResults`.
//!
//! The response carries compact results (`ExecutedResult`, FB8): the driver's rows are encoded on
//! the runtime's blocking pool and dropped there, never on the UI thread.
//!
//! Mirrors the query-mode branch of `executeTabSql` (`queryStore.ts:5755-6620`), `cancelTabExecution`
//! (`:7293-7360`), `closeTab` (`:3454`), and the history / refresh tail of `executeSql`
//! (`useSqlExecution.ts:430-456`). Everything runs on `services::runtime()`.
//!
//! Late results: a result that arrives after a successful `cancel` is returned like any other (the
//! model shows it, as Vue does). Only a `false` from `cancel` (nothing registered) lets the caller
//! leave the executing state and drop a late result.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dbx_app::events::{AppEvent, EventSink, NoopEventSink, QueryBatchProgress};
use dbx_app::query::ExecuteMultiRequest;
use dbx_core::backend_error::BackendError;
use dbx_core::connection::AppState;
use dbx_core::db::QueryResult;
use dbx_core::history::HistoryEntry;
use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use dbx_core::query::{ExecuteMultiResult, ManualTransactionExecutionOptions, MANUAL_TRANSACTION_IDLE_TIMEOUT_SECS};
use dbx_core::query_result_sql::{
    build_query_pagination_execution_plan, QueryPagination, QueryPaginationExecutionPlanOptions,
};
use dbx_core::storage::Storage;
use dbx_core::table_structure_sql::{SqliteTableStructurePreview, TableStructureSqlOptions};
use futures::future::BoxFuture;
use regex::Regex;
use serde_json::Value;

mod redis_run;

use super::rules::{self, MetadataRefresh};
use super::safety::{self, RiskLevel};
use crate::connections::connect_flow::PasswordPrompter;
use crate::connections::rules as connection_rules;
use crate::grid::{CellRef, CompactResult};
pub use crate::i18n::backend_errors::BackendErrorOrString;
use crate::redis::query_run::BatchExec;
use crate::services::{self, boxed_future, Services};
use crate::sidebar::loader;
use crate::sidebar::tables as sidebar_tables;

/// `CANCEL_QUERY_TIMEOUT_MS` (`queryStore.ts:117`).
pub const CANCEL_QUERY_TIMEOUT: Duration = Duration::from_millis(10_000);
/// The message of `withCancelQueryTimeout` (`queryStore.ts:552`).
pub const CANCEL_TIMEOUT_MESSAGE: &str = "Cancel request timed out after 10s.";
/// The error of an execution stopped before it was sent (`dispatch:skipped-cancelled`,
/// `queryStore.ts:6458-6462`). The surface has already left the executing state and drops it.
pub const CANCELLED_BEFORE_DISPATCH_MESSAGE: &str = "The query was cancelled before it was sent";
/// The error of a run whose answer nobody waits for any more (frontend timeout): a transaction it
/// began afterwards is rolled back at once.
const ABANDONED_MESSAGE: &str = "The query was abandoned; its transaction was rolled back";
/// A dispatched auto-commit run registers its id with dbx-core inside `execute_multi`, a moment
/// after the dispatch. `cancel` retries for this long while that run is still in flight.
const CANCEL_REGISTRATION_GRACE: Duration = Duration::from_millis(1_000);
const CANCEL_RETRY_INTERVAL: Duration = Duration::from_millis(20);
/// `MAX_QUERY_RESULT_MAX_ROWS`, the "no limit" row cap sent to agent cursors (`agentProtocolQueryResultMaxRows`).
const AGENT_MAX_ROWS: usize = rules::MAX_QUERY_RESULT_MAX_ROWS;
/// Owner decision 2026-11-07 (`docs/gpui/parity-gaps.md`, "Owner decision 2026-11-07"): the one
/// deliberate deviation from Tauri in query execution. Tauri skips pagination for a run of two or
/// more statements (`rules::single_selectable_statement` fails, so `page_limit` stays `None`) and
/// fetches up to `queryResultMaxRows` (100,000) rows of every statement; a `SELECT *` of a
/// 100,000-row table peaked near 300 MB. With this on, every result of such a run is paged with the
/// `pageSize` setting like a single statement: a statement the planner can rewrite
/// ([`plan_batch_pages`]) runs as `LIMIT`/`OFFSET` and gets a pager, any other statement keeps
/// Tauri's unpaged run but keeps at most one page of rows (`max_rows` = the page size, the result
/// says `truncated`).
///
/// The Vue rule itself is untouched in `rules.rs` (the query-parity fixture replays it): the
/// override is applied only here, at the call site in [`Executor`]'s dispatch. Set to `false` to get
/// Tauri's behaviour back.
pub const BATCH_PAGINATION_OWNER_OVERRIDE: bool = true;
/// `BACKGROUND_CLIENT_SESSION_SUFFIXES` (`queryStore.ts:116`).
const BACKGROUND_CLIENT_SESSION_SUFFIXES: [&str; 3] = ["count", "explain", "export"];
/// `NON_STREAMING_BATCH_DATABASE_TYPES` (`queryStore.ts:340`): no per-statement progress.
pub const NON_STREAMING_BATCH_TYPES: [&str; 3] = ["sqlserver", "turso", "cloudflare-d1"];
/// `TRANSACTION_SUPPORTED_TYPES` (`databaseFeatureSupport.ts:260`).
const TRANSACTION_SUPPORTED_TYPES: [&str; 4] = ["postgres", "mysql", "oracle", "jdbc"];
/// `DATABASE_AS_EXECUTION_SCHEMA_TYPES` (`jdbcDialect.ts:18`).
const DATABASE_AS_EXECUTION_SCHEMA_TYPES: [&str; 5] = ["hive", "kyuubi", "impala", "argo", "spark"];

// ---------------------------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------------------------

/// Where a tab runs its SQL (`tab.connectionId/database/schema/catalog`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryTarget {
    pub connection_id: String,
    pub database: String,
    pub schema: Option<String>,
    pub catalog: Option<String>,
}

/// `tab.autoCommit`: `Auto`, or `Manual` with the tab's open transaction session (`tab.txnSessionId`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TxnMode {
    Auto,
    Manual { session: Option<String> },
}

#[derive(Clone, Debug)]
pub struct ExecuteRequest {
    /// Also the client session id (`tabClientSessionId`).
    pub tab_id: String,
    pub target: QueryTarget,
    pub sql: String,
    /// Editor offset of `sql` (kept for the result model's source ranges).
    pub source_offset: Option<usize>,
    /// The page size setting (`editorSettings.pageSize`), already normalised.
    pub page_limit: usize,
    /// Rows to skip: 0 for a run, `(page - 1) * page_limit` when the pager asks for another page of
    /// one statement (`paginate` of `executeTabSql`).
    pub page_offset: usize,
    /// `effectiveQueryResultMaxRows`; `None` when the limit is off.
    pub max_rows: Option<usize>,
    pub global_timeout_secs: u64,
    /// The connection's "Global" radio (`query_timeout_inherit`, kept outside `ConnectionConfig`).
    pub timeout_inherit: bool,
    pub continue_on_error: bool,
    pub txn: TxnMode,
}

/// What [`Executor::execute_table_data`] adds to an [`ExecuteRequest`]: the table's key columns
/// (`resultKeyColumns`, sent on MySQL and PostgreSQL with the result byte cap).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TableDataPage {
    pub key_columns: Vec<String>,
}

/// `e.message`: the structured error's detail (or its code), else the text.
pub fn error_message(error: &BackendErrorOrString) -> String {
    match error {
        BackendErrorOrString::Structured(error) => error.detail().unwrap_or(error.code()).to_string(),
        BackendErrorOrString::Plain(text) => text.clone(),
    }
}

/// The first-page plan (`prepareQueryPaginationExecutionPlan`) as the tab keeps it
/// (`resultPageSql`, `resultPageLimit`, `resultPageOffset`, `resultCountSql`, ...).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PagePlan {
    /// `queryBaseSql`: the SQL the user ran.
    pub base_sql: String,
    /// What was sent to the database (the first page's SQL).
    pub sql_to_execute: String,
    pub page_sql: Option<String>,
    /// The limit the database was asked for (after the max-rows cap).
    pub page_limit: Option<usize>,
    /// The limit to display (`requestedPageLimit`), the page size setting.
    pub display_page_limit: Option<usize>,
    pub page_offset: Option<usize>,
    pub count_sql: Option<String>,
    pub exact_query_row_bound: Option<usize>,
    pub use_agent_result_session: bool,
    /// [`BATCH_PAGINATION_OWNER_OVERRIDE`]: one entry per statement of a multi-statement run (empty
    /// for a single statement). `page_limit` stays `None` for such a run, as in Tauri.
    pub batch: Vec<BatchPage>,
}

/// How one statement of a multi-statement run was planned under [`BATCH_PAGINATION_OWNER_OVERRIDE`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchPage {
    /// Position of the statement in the script (`statement_ranges`), which a result's
    /// `statement_index` refers to.
    pub statement_index: usize,
    /// The statement as written, without the paging.
    pub statement: String,
    /// Rewritten with `LIMIT`/`OFFSET`: the result is one page and the pager can fetch the others.
    /// False: sent as written, with at most one page of rows kept.
    pub paged: bool,
    /// The page size (after the max-rows cap).
    pub limit: usize,
}

/// One statement's result as the surface gets it: dbx-core's [`ExecuteMultiResult`] with its rows
/// already compacted (FB8), on the runtime and not on the UI thread. The `Vec<Vec<Value>>` of the
/// driver is gone by the time the response is returned. `Debug` prints sizes, not cells.
#[derive(Debug)]
pub struct ExecutedResult {
    pub result: Arc<CompactResult>,
    pub execution_error: bool,
    pub statement_index: Option<usize>,
    pub error: Option<BackendError>,
    pub server_message: bool,
}

#[derive(Debug)]
pub struct ExecuteResponse {
    pub outcome: Result<Vec<ExecutedResult>, BackendErrorOrString>,
    pub page: PagePlan,
    /// The tab's transaction session after this run (`tab.txnSessionId`).
    pub txn_session: Option<String>,
    /// `tab.txnAutoRolledBack`.
    pub txn_auto_rolled_back: bool,
    /// The tab must go back to auto-commit (`tab.autoCommit = true`): the database has no manual
    /// transactions, or the read-only legacy fallback applied.
    pub forced_auto_commit: bool,
    /// Set only on a successful run (`sqlMetadataRefreshTarget(sql, schema)`).
    pub refresh: MetadataRefresh,
    pub elapsed_ms: u128,
    /// False when nothing reached dbx-core (missing database, connect failure).
    pub dispatched: bool,
    /// The tab has no database and the connection needs one: the surface shows `editor.selectDatabaseRequired`.
    pub missing_database: bool,
    /// The frontend timeout fired (`withFrontendQueryTimeout`): the surface shows
    /// `editor.queryTimeoutError` with these seconds. The backend task keeps running, as in Vue.
    pub frontend_timeout_secs: Option<u64>,
    /// `tab.result.affected_rows` for the history row: the displayed result of a successful run.
    pub displayed_affected_rows: Option<i64>,
    /// `exactTotalFromIncompletePage` for a single result.
    pub exact_total: Option<usize>,
    /// `annotateQueryResultSources`: one entry per result, parallel to a successful outcome.
    pub sources: SourceAnnotations,
    /// The database a run moved the tab to (a Redis `SELECT n`; P5.7 reuses it for Mongo `use`).
    /// `None` for every SQL response and for a batch whose database did not change.
    pub final_database: Option<String>,
    /// A Redis batch that ran a mutating command: the database each ran on (the key-name completion
    /// of those databases is stale, and the sidebar counts are refreshed). Empty for everything else.
    pub redis_invalidated_dbs: Vec<u32>,
}

impl ExecuteResponse {
    pub(crate) fn new(req: &ExecuteRequest) -> Self {
        Self {
            outcome: Ok(Vec::new()),
            page: PagePlan { base_sql: req.sql.clone(), sql_to_execute: req.sql.clone(), ..PagePlan::default() },
            txn_session: match &req.txn {
                TxnMode::Manual { session } => session.clone(),
                TxnMode::Auto => None,
            },
            txn_auto_rolled_back: false,
            forced_auto_commit: false,
            refresh: MetadataRefresh::None,
            elapsed_ms: 0,
            dispatched: false,
            missing_database: false,
            frontend_timeout_secs: None,
            displayed_affected_rows: None,
            exact_total: None,
            sources: SourceAnnotations::default(),
            final_database: None,
            redis_invalidated_dbs: Vec::new(),
        }
    }
}

/// The `options` of `executeMultiWithProgress` that the batch callers set; everything else is unset.
#[derive(Clone, Debug, Default)]
pub struct MultiOptions {
    pub max_rows: Option<usize>,
    pub continue_on_error: bool,
    pub timeout_secs: Option<u64>,
}

/// One [`StatementOutcome`] per `execute_multi` result: its index, its error flag, and its first cell
/// as text (`String(result.rows[0]?.[0] ?? ...)`, `batchTableDrop.ts:28-30`; a null or missing cell is
/// `None`).
pub fn statement_outcomes(results: &[ExecuteMultiResult]) -> Vec<crate::objects::batch::StatementOutcome> {
    results
        .iter()
        .map(|result| crate::objects::batch::StatementOutcome {
            statement_index: result.statement_index,
            execution_error: result.execution_error,
            message: result.result.rows.first().and_then(|row| row.first()).and_then(|cell| match cell {
                Value::Null => None,
                Value::String(text) => Some(text.clone()),
                other => Some(other.to_string()),
            }),
        })
        .collect()
}

/// The first failed statement of an outcome (`firstQueryExecutionError`).
#[derive(Clone, Debug)]
pub struct Failure {
    pub error: Option<BackendError>,
    /// `rows[0][0]` of the error result, or the error message: used when `error` is `None`, and
    /// as the `translateBackendError` fallback detail.
    pub raw: String,
}

/// `firstQueryExecutionError`: the whole-run error, else the first statement with `execution_error`.
pub fn first_failure(outcome: &Result<Vec<ExecutedResult>, BackendErrorOrString>) -> Option<Failure> {
    match outcome {
        Err(BackendErrorOrString::Structured(error)) => {
            Some(Failure { error: Some(error.clone()), raw: error.detail().unwrap_or(error.code()).to_string() })
        }
        Err(BackendErrorOrString::Plain(text)) => Some(Failure { error: None, raw: text.clone() }),
        Ok(results) => results.iter().find(|result| result.execution_error).map(|result| Failure {
            error: result.error.clone(),
            raw: match result.result.rows.cell(0, 0) {
                Some(CellRef::Str(text)) => text.to_string(),
                Some(CellRef::Null) | None => String::new(),
                Some(other) => other.to_value().to_string(),
            },
        }),
    }
}

/// Compacts the rows of every result and drops the source `Vec<Vec<Value>>` (each row as soon as it
/// is encoded). Blocking work: it runs on the runtime's blocking pool ([`compact_results`]), never
/// on the UI thread. After a large result the freed pages go back to the OS
/// ([`crate::memory::release_after_free`]), from this worker thread.
fn compact_blocking(results: Vec<ExecuteMultiResult>) -> Vec<ExecutedResult> {
    let mut freed = 0usize;
    let compacted = results
        .into_iter()
        .map(|item| {
            let ExecuteMultiResult { result, execution_error, statement_index, error, server_message, .. } = item;
            // The `Value` slots of the rows about to be freed, plus (about) their text, which the
            // encoded bytes measure.
            freed += result.rows.iter().map(Vec::len).sum::<usize>() * size_of::<Value>();
            let compact = CompactResult::from(result);
            freed += compact.rows.heap_bytes();
            ExecutedResult { result: Arc::new(compact), execution_error, statement_index, error, server_message }
        })
        .collect();
    crate::memory::release_after_free(freed);
    compacted
}

/// [`compact_blocking`] on the blocking pool of the runtime this runs in.
async fn compact_results(results: Vec<ExecuteMultiResult>) -> Result<Vec<ExecutedResult>, BackendErrorOrString> {
    tokio::task::spawn_blocking(move || compact_blocking(results))
        .await
        .map_err(|error| BackendErrorOrString::Plain(format!("The result conversion stopped unexpectedly: {error}")))
}

/// Where the executor finds a connection's config and makes sure it is open. Every future runs on
/// the dbx-core runtime (Storage and the Keychain block; dbx-core needs the tokio context).
pub trait ConnectionAccess: Send + Sync + 'static {
    fn config(&self, connection_id: &str) -> BoxFuture<'static, Option<ConnectionConfig>>;
    /// Every copy of the connection that may hold a secret: the live one (with a password typed
    /// into the prompt) and the saved one. For scrubbing text, never for connecting.
    fn secret_configs(&self, connection_id: &str) -> BoxFuture<'static, Vec<ConnectionConfig>>;
    /// `connectionStore.ensureConnected`.
    fn ensure_connected(&self, config: ConnectionConfig) -> BoxFuture<'static, Result<String, String>>;
}

/// The configs `AppState` already holds; the pool is created on demand by dbx-core.
struct StateAccess(Arc<AppState>);

impl ConnectionAccess for StateAccess {
    fn config(&self, connection_id: &str) -> BoxFuture<'static, Option<ConnectionConfig>> {
        let state = self.0.clone();
        let id = connection_id.to_string();
        Box::pin(async move { state.configs.read().await.get(&id).cloned() })
    }

    fn secret_configs(&self, connection_id: &str) -> BoxFuture<'static, Vec<ConnectionConfig>> {
        let config = self.config(connection_id);
        Box::pin(async move { config.await.into_iter().collect() })
    }

    fn ensure_connected(&self, config: ConnectionConfig) -> BoxFuture<'static, Result<String, String>> {
        Box::pin(async move { Ok(config.id) })
    }
}

/// Saved connections plus the password prompt (`sidebar::loader::ensure_connected`).
struct ServicesAccess {
    services: Services,
    prompter: Arc<dyn PasswordPrompter>,
}

impl ConnectionAccess for ServicesAccess {
    /// The live config when the connection is open (it is authoritative after `ensure_connected`
    /// and costs no Keychain read), else the saved one, hydrated alone.
    fn config(&self, connection_id: &str) -> BoxFuture<'static, Option<ConnectionConfig>> {
        let services = self.services.clone();
        let id = connection_id.to_string();
        Box::pin(async move {
            if let Some(live) = services.state.configs.read().await.get(&id).cloned() {
                return Some(live);
            }
            services.connections().get(&id).await.ok().flatten()
        })
    }

    /// The shared lookup (`crate::secrets::secret_configs`): the live config plus the saved one.
    fn secret_configs(&self, connection_id: &str) -> BoxFuture<'static, Vec<ConnectionConfig>> {
        let services = self.services.clone();
        let id = connection_id.to_string();
        Box::pin(async move { crate::secrets::secret_configs(&services, &id).await })
    }

    fn ensure_connected(&self, config: ConnectionConfig) -> BoxFuture<'static, Result<String, String>> {
        let services = self.services.clone();
        let prompter = self.prompter.clone();
        Box::pin(async move { loader::ensure_connected(&services, config, prompter.as_ref()).await })
    }
}

/// One execution between `execute` and its answer.
#[derive(Clone, Copy, Debug, Default)]
struct InFlight {
    /// Stop (or a tab close) was pressed.
    cancelled: bool,
    /// The SQL was handed to dbx-core.
    dispatched: bool,
    /// It runs in a manual transaction (dbx-core registers no execution id for those).
    manual: bool,
}

type Executions = Arc<Mutex<HashMap<String, InFlight>>>;

fn lock_executions(executions: &Executions) -> MutexGuard<'_, HashMap<String, InFlight>> {
    executions.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Stop for `execution_id` (only one `execute` registered is marked).
fn mark_cancelled(executions: &Executions, execution_id: &str) {
    if let Some(flight) = lock_executions(executions).get_mut(execution_id) {
        flight.cancelled = true;
    }
}

/// `dispatch:skipped-cancelled`: claims the dispatch of `execution_id`, `false` when Stop came
/// first. An execution `execute` did not register (a direct `run`) is never refused.
fn claim_dispatch(executions: &Executions, execution_id: &str, manual: bool) -> bool {
    let mut executions = lock_executions(executions);
    match executions.get_mut(execution_id) {
        Some(flight) if flight.cancelled => false,
        Some(flight) => {
            flight.dispatched = true;
            flight.manual = manual;
            true
        }
        None => true,
    }
}

/// Whether `execution_id` is a dispatched auto-commit run that has not answered yet.
fn awaits_registration(executions: &Executions, execution_id: &str) -> bool {
    lock_executions(executions).get(execution_id).is_some_and(|flight| flight.dispatched && !flight.manual)
}

#[derive(Clone)]
pub struct Executor {
    state: Arc<AppState>,
    storage: Storage,
    access: Arc<dyn ConnectionAccess>,
    /// The executions in flight, shared by every clone: `cancel` marks one, `dispatch` checks it
    /// right before the SQL goes out (`queryStore.ts:6458-6462`).
    executions: Executions,
    /// The Redis batch backend; `None` is `dbx_app::redis` over `state` ([`redis_run`]).
    batch_exec: Option<Arc<dyn BatchExec>>,
}

// ---------------------------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------------------------

/// `supportsTransaction(dbType)`.
pub fn supports_transaction(db_type: &str) -> bool {
    TRANSACTION_SUPPORTED_TYPES.contains(&db_type)
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.is_empty())
}

/// `connectionQueryExecutionSchema(conn, database, schema, dataMode = false)` (`jdbcDialect.ts:235`).
pub fn connection_query_execution_schema(
    config: &ConnectionConfig,
    database: &str,
    schema: Option<&str>,
) -> Option<String> {
    let schema = non_empty(schema);
    if config.db_type.as_str() == "jdbc" && connection_rules::infer_jdbc_dialect(config) == Some("databend") {
        return schema.or_else(|| non_empty(Some(database))).map(str::to_string);
    }
    if sidebar_tables::uses_database_object_tree_mode(config) {
        return None;
    }
    if let Some(schema) = schema {
        return Some(schema.to_string());
    }
    let effective = connection_rules::effective_database_type(config);
    if DATABASE_AS_EXECUTION_SCHEMA_TYPES.contains(&effective) {
        return non_empty(Some(database)).map(str::to_string);
    }
    None
}

/// `dataTabExecutionDatabase(conn, database, catalog)` (`dataTabExecutionDatabase.ts`).
pub fn execution_database(config: &ConnectionConfig, database: &str, catalog: Option<&str>) -> String {
    if catalog.map(rules::js_trim).unwrap_or("").is_empty() {
        return database.to_string();
    }
    let effective = connection_rules::effective_database_type(config);
    if effective != "doris" && effective != "starrocks" {
        return database.to_string();
    }
    // External catalog namespaces qualify the SQL name; they are not valid session databases.
    config.database.clone().unwrap_or_default()
}

/// `query_session_database` of the Tauri `close_client_connection_session` command.
fn query_session_database<'a>(database: &'a str, catalog: Option<&str>) -> Option<&'a str> {
    if database.trim().is_empty() || catalog.is_some() {
        None
    } else {
        Some(database)
    }
}

fn parse_database_type(name: &str) -> Option<DatabaseType> {
    serde_json::from_value(Value::String(name.to_string())).ok()
}

/// `sqlServerUseDatabaseFromStatement` (`sqlCompletionLookupTarget.ts:49`).
pub fn sql_server_use_database_from_statement(statement: &str) -> Option<String> {
    static USE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = USE.get_or_init(|| {
        Regex::new(r#"(?iu)^USE\s+(?:\[((?:[^\]]|\]\])*)\]|"((?:[^"]|"")*)"|([\p{L}_@#][\p{L}\p{N}_@$#]*))\s*;?\s*$"#)
            .expect("valid regex")
    });
    let rest = without_leading_comments(statement);
    let caps = re.captures(&rest)?;
    if let Some(m) = caps.get(1) {
        return Some(m.as_str().replace("]]", "]"));
    }
    if let Some(m) = caps.get(2) {
        return Some(m.as_str().replace("\"\"", "\""));
    }
    caps.get(3).map(|m| m.as_str().to_string())
}

/// `sqlStatementWithoutLeadingComments`: leading `--` and `/* */` comments dropped; an unclosed
/// block comment leaves nothing.
fn without_leading_comments(statement: &str) -> String {
    let mut rest = rules::js_trim(statement).to_string();
    loop {
        let trimmed = rest.trim_start().to_string();
        if let Some(after) = trimmed.strip_prefix("--") {
            rest = match after.find('\n') {
                Some(newline) => after[newline + 1..].trim_start().to_string(),
                None => String::new(),
            };
            continue;
        }
        if let Some(after) = trimmed.strip_prefix("/*") {
            match after.find("*/") {
                Some(end) => {
                    rest = after[end + 2..].trim_start().to_string();
                    continue;
                }
                None => return String::new(),
            }
        }
        return trimmed;
    }
}

/// `SqlServerLeadingUseScript`: a script of `USE db` statements followed by one query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SqlServerUseScript {
    pub query_sql: String,
    pub query_from: usize,
    pub query_to: usize,
    pub database: String,
}

/// `sqlServerLeadingUseScript` (`sqlCompletionLookupTarget.ts:74`); offsets are bytes.
pub fn sql_server_leading_use_script(sql: &str) -> Option<SqlServerUseScript> {
    let statements = rules::executable_statement_ranges(sql, Some(DatabaseType::SqlServer));
    if statements.len() < 2 {
        return None;
    }
    let query = statements.last()?;
    let mut database = None;
    for statement in &statements[..statements.len() - 1] {
        database = Some(sql_server_use_database_from_statement(&statement.sql)?);
    }
    Some(SqlServerUseScript {
        query_sql: query.sql.clone(),
        query_from: query.from,
        query_to: query.to,
        database: database?,
    })
}

/// `replaceSqlServerLeadingUseQuery` (`sqlCompletionLookupTarget.ts:91`).
pub fn replace_sql_server_leading_use_query(sql: &str, script: &SqlServerUseScript, query_sql: &str) -> String {
    let suffix = &sql[script.query_to..];
    let semicolon_follows = suffix.trim_start().starts_with(';');
    let replacement = if semicolon_follows {
        let trimmed = query_sql.trim_end();
        trimmed.strip_suffix(';').unwrap_or(query_sql).to_string()
    } else {
        query_sql.to_string()
    };
    format!("{}{}{}", &sql[..script.query_from], replacement, suffix)
}

/// What `annotateQueryResultSource` sets on one result.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SourceAnnotation {
    pub source_statement: String,
    pub source_label: Option<String>,
    /// Editor byte offsets of the statement, when the run knows where `sql` sits in the editor.
    pub source_from: Option<usize>,
    pub source_to: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SourceAnnotations {
    /// Parallel to the outcome's results; `None` where no statement matches.
    pub items: Vec<Option<SourceAnnotation>>,
    /// The database a successful `USE` switched to (SQL Server): the tab follows it.
    pub sql_server_use_database: Option<String>,
}

/// `annotateQueryResultSources` (`queryStore.ts:317-338`): each result is matched to its statement
/// by `statement_index` (else by order), gets the statement text, the source label (a `-- name:`
/// preamble wins) and, with `source_offset`, its editor range. A successful SQL Server `USE`
/// changes the database later labels are qualified with.
pub fn annotate_result_sources(
    results: &[ExecuteMultiResult],
    sql: &str,
    database: Option<&str>,
    db: Option<DatabaseType>,
    source_offset: Option<usize>,
) -> SourceAnnotations {
    let statements = rules::statement_ranges(sql, db);
    let mut next_index = 0;
    let mut source_database = database.map(str::to_string);
    let mut use_database = None;
    let mut items = Vec::with_capacity(results.len());
    for result in results {
        let source_index = result.statement_index.unwrap_or(next_index);
        next_index = next_index.max(source_index + 1);
        let Some(statement) = statements.get(source_index) else {
            items.push(None);
            continue;
        };
        let mut label = db.and_then(|_| rules::result_source_label(&statement.sql, source_database.as_deref(), db));
        if let Some(name) = rules::result_name_from_preamble(&sql[statement.hit_from..statement.from]) {
            label = Some(name);
        }
        items.push(Some(SourceAnnotation {
            source_statement: statement.sql.clone(),
            source_label: label,
            source_from: source_offset.map(|offset| offset + statement.from),
            source_to: source_offset.map(|offset| offset + statement.to),
        }));
        if db == Some(DatabaseType::SqlServer) && !result.execution_error {
            if let Some(used) = sql_server_use_database_from_statement(&statement.sql) {
                source_database = Some(used.clone());
                use_database = Some(used);
            }
        }
    }
    SourceAnnotations { items, sql_server_use_database: use_database }
}

/// The first-page plan for a query tab (`queryStore.ts:6378-6426`).
pub fn plan_first_page(
    sql: &str,
    db_type: Option<DatabaseType>,
    effective_type: &str,
    use_agent_cursor: bool,
    page_limit: usize,
    max_rows: Option<usize>,
) -> PagePlan {
    plan_page(sql, db_type, effective_type, use_agent_cursor, page_limit, 0, max_rows)
}

/// The plan of one page of a query tab: the first page is `page_offset == 0`
/// (`prepareQueryPaginationExecutionPlan` with `limitQueryPagination`), a later page is what
/// `paginate` asks for. `sql` is one statement for a later page.
pub fn plan_page(
    sql: &str,
    db_type: Option<DatabaseType>,
    effective_type: &str,
    use_agent_cursor: bool,
    page_limit: usize,
    page_offset: usize,
    max_rows: Option<usize>,
) -> PagePlan {
    let (limit, offset) = rules::limit_pagination(page_limit, page_offset, max_rows);
    let base_sql = sql.to_string();
    let use_script = (effective_type == "sqlserver").then(|| sql_server_leading_use_script(sql)).flatten();
    let planned_sql = use_script.as_ref().map_or(sql, |script| script.query_sql.as_str()).to_string();
    let planned_base = use_script.as_ref().map_or(sql, |script| script.query_sql.as_str()).to_string();
    let plan = build_query_pagination_execution_plan(QueryPaginationExecutionPlanOptions {
        sql: planned_sql,
        query_base_sql: planned_base,
        database_type: db_type,
        pagination: QueryPagination { limit, offset, session_id: None },
        use_agent_cursor,
        first_page_uses_actual_sql: false,
    });
    let can_paginate_use_script =
        use_script.is_some() && plan.page_sql.is_some() && plan.page_limit.is_some() && plan.page_offset.is_some();
    if use_script.is_some() && !can_paginate_use_script {
        return PagePlan { base_sql, sql_to_execute: sql.to_string(), display_page_limit: None, ..PagePlan::default() };
    }
    let replace = |source: &str, replacement: &str| match &use_script {
        Some(script) => replace_sql_server_leading_use_query(source, script, replacement),
        None => replacement.to_string(),
    };
    PagePlan {
        sql_to_execute: replace(sql, &plan.sql_to_execute),
        page_sql: plan.page_sql.as_deref().map(|page| replace(sql, page)),
        page_limit: plan.page_limit,
        display_page_limit: plan.page_limit.map(|_| page_limit),
        page_offset: plan.page_offset,
        count_sql: plan.count_sql.as_deref().map(|count| replace(&base_sql, count)),
        exact_query_row_bound: plan.exact_query_row_bound,
        use_agent_result_session: plan.use_agent_result_session,
        batch: Vec::new(),
        base_sql,
    }
}

/// What [`plan_batch_pages`] decided for a multi-statement script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchPlan {
    /// The script to send: the original text with every rewritable statement replaced by its
    /// first page. Everything else (separators, comments, other statements) is byte for byte as written.
    pub sql_to_execute: String,
    pub items: Vec<BatchPage>,
    /// The row cap of every statement: the page size after the max-rows cap.
    pub limit: usize,
}

/// [`BATCH_PAGINATION_OWNER_OVERRIDE`]: pages every statement of a script of two or more statements.
/// Each statement goes through the same planner as a single run (`build_query_pagination_execution_plan`,
/// no agent cursor); when it yields a `LIMIT`/`OFFSET` page, that statement's text range is replaced by
/// the first page. A statement the planner cannot rewrite safely stays as written and is only capped
/// by `limit` rows. `None` for fewer than two statements.
pub fn plan_batch_pages(
    sql: &str,
    db_type: Option<DatabaseType>,
    page_limit: usize,
    max_rows: Option<usize>,
) -> Option<BatchPlan> {
    let statements = rules::statement_ranges(sql, db_type);
    if statements.len() < 2 {
        return None;
    }
    let (limit, offset) = rules::limit_pagination(page_limit, 0, max_rows);
    let mut rewrites: Vec<(usize, usize, String)> = Vec::new();
    let mut items = Vec::with_capacity(statements.len());
    for (statement_index, statement) in statements.iter().enumerate() {
        let plan = build_query_pagination_execution_plan(QueryPaginationExecutionPlanOptions {
            sql: statement.sql.clone(),
            query_base_sql: statement.sql.clone(),
            database_type: db_type,
            pagination: QueryPagination { limit, offset, session_id: None },
            use_agent_cursor: false,
            first_page_uses_actual_sql: false,
        });
        // The range must still be the statement's text, else the splice below could cut a character.
        let in_place = sql.get(statement.from..statement.to) == Some(statement.sql.as_str());
        let paged = in_place && plan.page_sql.is_some() && !plan.use_agent_result_session;
        if paged {
            // The original `;` after the statement stays, so the rewritten text drops its own.
            let page = plan.sql_to_execute.trim_end().trim_end_matches(';').trim_end().to_string();
            rewrites.push((statement.from, statement.to, page));
        }
        items.push(BatchPage { statement_index, statement: statement.sql.clone(), paged, limit });
    }
    let mut sql_to_execute = sql.to_string();
    for (from, to, page) in rewrites.into_iter().rev() {
        sql_to_execute.replace_range(from..to, &page);
    }
    Some(BatchPlan { sql_to_execute, items, limit })
}

/// `new Date().toISOString()`.
pub fn iso_timestamp_ms(now: SystemTime) -> String {
    let millis = now.duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis() as i64);
    let (days, rem) = (millis.div_euclid(86_400_000), millis.rem_euclid(86_400_000));
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3_600_000,
        rem / 60_000 % 60,
        rem / 1000 % 60,
        rem % 1000
    )
}

/// The `historyStore.add` entry for one execution (`useSqlExecution.ts:430-444`): a fresh uuid, the
/// time now, `activity_kind`, `operation`, and `affected_rows` only on success. `first_error` is the
/// already translated failure text. The entry holds the SQL and the target, never a secret.
pub fn history_entry(
    target: &QueryTarget,
    connection_name: &str,
    sql: &str,
    elapsed_ms: u128,
    first_error: Option<String>,
    affected_rows: Option<i64>,
) -> HistoryEntry {
    let success = first_error.is_none();
    HistoryEntry {
        id: uuid::Uuid::new_v4().to_string(),
        connection_id: target.connection_id.clone(),
        connection_name: connection_name.to_string(),
        database: target.database.clone(),
        sql: sql.to_string(),
        executed_at: iso_timestamp_ms(SystemTime::now()),
        execution_time_ms: elapsed_ms,
        success,
        error: first_error,
        activity_kind: rules::classify_sql_activity_kind(sql).as_str().to_string(),
        operation: rules::primary_sql_operation(sql),
        target: String::new(),
        affected_rows: if success { affected_rows } else { None },
        rollback_sql: None,
        details_json: None,
    }
}

/// Replaces every secret of `configs` in `text` (each config's vaulted secrets as
/// `secrets::split_connection` lists them, plus the live password typed into the prompt), and any
/// URL userinfo password or secret-named parameter the text itself carries.
pub fn scrub_secrets(text: &str, configs: &[ConnectionConfig]) -> String {
    let secrets: Vec<String> = configs.iter().flat_map(crate::secrets::connection_secret_values).collect();
    crate::secrets::scrub_text(text, &secrets)
}

/// [`scrub_secrets`] over every string value of a history row's `details_json`. Text that is not
/// JSON is scrubbed as plain text.
pub fn scrub_details_json(details: &str, configs: &[ConnectionConfig]) -> String {
    fn walk(value: &mut serde_json::Value, configs: &[ConnectionConfig]) {
        match value {
            serde_json::Value::String(text) => *text = scrub_secrets(text, configs),
            serde_json::Value::Array(items) => items.iter_mut().for_each(|item| walk(item, configs)),
            serde_json::Value::Object(map) => map.values_mut().for_each(|item| walk(item, configs)),
            _ => {}
        }
    }
    match serde_json::from_str::<serde_json::Value>(details) {
        Ok(original) => {
            let mut value = original.clone();
            walk(&mut value, configs);
            // Untouched details keep their exact text (key order included).
            if value == original {
                details.to_owned()
            } else {
                serde_json::to_string(&value).unwrap_or_default()
            }
        }
        Err(_) => scrub_secrets(details, configs),
    }
}

/// `isUnsupportedManualTransactionMethod` (`errorUtils.ts:95`).
fn is_unsupported_manual_transaction_method(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("begin_manual_transaction")
        && (lower.contains("unknown method") || lower.contains("method not found"))
}

/// The catch block's transaction rules (`queryStore.ts:6838-6860`, without Oracle's sticky bit).
fn apply_txn_failure_rules(message: &str, txn: &mut TxnState) {
    static IDLE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static DISPOSED: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let idle = IDLE.get_or_init(|| Regex::new(r"(?i)5 minutes of inactivity").expect("valid regex"));
    let disposed = DISPOSED.get_or_init(|| {
        Regex::new(r"(?i)rolled.?back|transaction session not found|agent runtime terminated").expect("valid regex")
    });
    if idle.is_match(message) || message.contains("5 分钟无操作") || message.contains("已自动回滚") {
        txn.session = None;
        txn.auto_rolled_back = true;
    } else if disposed.is_match(message) {
        txn.session = None;
        txn.auto_rolled_back = false;
    }
}

#[derive(Clone, Debug, Default)]
struct TxnState {
    session: Option<String>,
    auto_rolled_back: bool,
    forced_auto: bool,
    /// The caller stopped waiting (frontend timeout): a session begun from now on is not handed
    /// to anyone, so it is rolled back at once.
    abandoned: bool,
}

/// Hands a freshly begun `session` to the run, unless the run was abandoned meanwhile.
fn adopt_session(txn: &Mutex<TxnState>, session: &str) -> bool {
    let mut txn = txn.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if txn.abandoned {
        return false;
    }
    txn.session = Some(session.to_string());
    true
}

/// Whether the dbx-core session `session` runs on the request's connection, database and schema.
/// An unknown session counts as matching: running in it fails with "session not found".
async fn session_matches_target(state: &AppState, session: &str, params: &Params) -> bool {
    let sessions = state.transaction_sessions.read().await;
    sessions.get(session).is_none_or(|open| {
        open.connection_id == params.connection_id && open.database == params.database && open.schema == params.schema
    })
}

/// Everything the dispatched task needs, owned.
#[derive(Clone)]
struct Params {
    connection_id: String,
    database: String,
    schema: Option<String>,
    catalog: Option<String>,
    sql: String,
    execution_id: String,
    client_session_id: String,
    page_limit: Option<usize>,
    /// [`BATCH_PAGINATION_OWNER_OVERRIDE`]: the row cap of every statement of a multi-statement run
    /// (what a statement keeps when it could not be rewritten into a page).
    batch_limit: Option<usize>,
    use_agent_result_session: bool,
    max_rows: Option<usize>,
    timeout_secs: u64,
    continue_on_error: bool,
    /// A table-data page on MySQL / PostgreSQL: `maxResultBytes` and `resultKeyColumns`
    /// (`queryStore.ts:6485-6491`).
    table_data: Option<(usize, Vec<String>)>,
}

impl Params {
    /// The per-statement row cap: the single statement's page limit, else the batch override's.
    fn row_limit(&self) -> Option<usize> {
        self.page_limit.or(self.batch_limit)
    }

    /// `executionOptions` of `executeWithoutManualTransaction` (`queryStore.ts:6471-6496`).
    fn multi_request(&self) -> ExecuteMultiRequest {
        let (max_rows, fetch_size, page_size) = match self.row_limit() {
            Some(limit) if self.use_agent_result_session => {
                // Agent cursors apply maxRows cumulatively across fetched pages.
                (Some(self.max_rows.unwrap_or(AGENT_MAX_ROWS)), Some(limit), Some(limit))
            }
            Some(limit) => (Some(limit), Some(limit), None),
            None => (Some(self.max_rows.unwrap_or(AGENT_MAX_ROWS)), None, None),
        };
        ExecuteMultiRequest {
            connection_id: self.connection_id.clone(),
            database: self.database.clone(),
            sql: self.sql.clone(),
            schema: self.schema.clone(),
            catalog: self.catalog.clone(),
            execution_id: Some(self.execution_id.clone()),
            max_rows,
            fetch_size,
            page_size,
            client_session_id: Some(self.client_session_id.clone()),
            timeout_secs: Some(self.timeout_secs),
            continue_on_error: Some(self.continue_on_error),
            max_result_bytes: self.table_data.as_ref().map(|(bytes, _)| *bytes),
            result_key_columns: self.table_data.as_ref().map(|(_, keys)| keys.clone()),
            ..Default::default()
        }
    }
}

/// Forwards `query-batch-progress` of one execution to a callback (`executeMultiWithProgress`
/// filters by execution id, `tauri.ts:1576-1579`).
struct ProgressSink {
    execution_id: String,
    callback: Mutex<Box<dyn Fn(QueryBatchProgress) + Send>>,
}

impl EventSink for ProgressSink {
    fn emit(&self, event: AppEvent) {
        match event {
            AppEvent::QueryBatchProgress(progress) if progress.execution_id == self.execution_id => {
                let callback = self.callback.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                callback(progress);
            }
            AppEvent::QueryBatchProgress(_) => {}
        }
    }
}

async fn run_auto(
    state: &AppState,
    params: &Params,
    events: Arc<dyn EventSink>,
) -> Result<Vec<ExecuteMultiResult>, BackendErrorOrString> {
    dbx_app::query::execute_multi(state, params.multi_request(), events).await.map_err(BackendErrorOrString::Structured)
}

fn manual_options(params: &Params) -> ManualTransactionExecutionOptions {
    // `useAgentResultSession` sends the cumulative cap and the page size; otherwise the page limit is the cap.
    if params.use_agent_result_session {
        ManualTransactionExecutionOptions {
            max_rows: Some(params.max_rows.unwrap_or(AGENT_MAX_ROWS)),
            page_size: params.page_limit,
            ..Default::default()
        }
    } else {
        ManualTransactionExecutionOptions {
            max_rows: Some(params.row_limit().unwrap_or(params.max_rows.unwrap_or(AGENT_MAX_ROWS))),
            ..Default::default()
        }
    }
}

/// `execute_in_manual_transaction` with the expired-session mapping of the Tauri command
/// (`src-tauri/src/commands/query.rs:359-390`).
async fn execute_in_session(
    state: &AppState,
    session: &str,
    params: &Params,
) -> Result<Vec<ExecuteMultiResult>, BackendErrorOrString> {
    dbx_core::query::execute_in_manual_transaction_with_options(
        state,
        session,
        &params.sql,
        &params.database,
        params.schema.as_deref(),
        manual_options(params),
    )
    .await
    .map_err(|error| {
        if dbx_core::query::is_manual_transaction_session_expired_error(&error) {
            BackendErrorOrString::Structured(BackendError::from_manual_transaction_session_expired(
                MANUAL_TRANSACTION_IDLE_TIMEOUT_SECS,
            ))
        } else {
            BackendErrorOrString::Plain(error)
        }
    })
}

/// `isManualTransactionSessionExpired` for the mapped error.
fn is_session_expired(error: &BackendErrorOrString) -> bool {
    match error {
        BackendErrorOrString::Structured(error) => error.code() == "DBX-TXN-1001",
        BackendErrorOrString::Plain(text) => dbx_core::query::is_manual_transaction_session_expired_error(text),
    }
}

async fn begin(state: &AppState, params: &Params) -> Result<String, String> {
    dbx_core::query::begin_manual_transaction(
        state,
        &params.connection_id,
        &params.database,
        params.schema.as_deref(),
        params.catalog.as_deref(),
    )
    .await
}

/// The manual-transaction branch (`queryStore.ts:6523-6577`): begin when the tab has no session,
/// run in it, and on an expired session start a fresh one and run once more.
async fn run_manual(
    state: &AppState,
    params: &Params,
    txn: &Mutex<TxnState>,
    events: Arc<dyn EventSink>,
) -> Result<Vec<ExecuteMultiResult>, BackendErrorOrString> {
    let lock = || txn.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut existing = lock().session.clone();
    if let Some(session) = existing.clone() {
        if !session_matches_target(state, &session, params).await {
            // The session belongs to another target (the tab moved since it began): the SQL must
            // run where the guards looked, so that transaction is rolled back and a new one begins.
            if let Err(error) = boxed_future(|| dbx_core::query::rollback_manual_transaction(state, &session)).await {
                eprintln!("DBX_GPUI stale-transaction-rollback-error {error}");
            }
            lock().session = None;
            existing = None;
        }
    }
    let session = match existing {
        Some(session) => session,
        None => match boxed_future(|| begin(state, params)).await {
            Ok(session) => {
                if !adopt_session(txn, &session) {
                    let _ = boxed_future(|| dbx_core::query::rollback_manual_transaction(state, &session)).await;
                    return Err(BackendErrorOrString::Plain(ABANDONED_MESSAGE.to_string()));
                }
                session
            }
            Err(error) => {
                let risk = safety::classify_sql_risk(&params.sql).risk;
                if !is_unsupported_manual_transaction_method(&error) || risk != RiskLevel::Read {
                    return Err(BackendErrorOrString::Plain(error));
                }
                // Legacy agent without manual transactions: a read runs in auto-commit.
                {
                    let mut txn = lock();
                    txn.session = None;
                    txn.auto_rolled_back = false;
                    txn.forced_auto = true;
                }
                return boxed_future(|| run_auto(state, params, events)).await;
            }
        },
    };
    match boxed_future(|| execute_in_session(state, &session, params)).await {
        Err(error) if is_session_expired(&error) => {
            // The backend discarded the expired session; the replacement starts fresh.
            {
                let mut txn = lock();
                txn.session = None;
                txn.auto_rolled_back = true;
            }
            let refreshed = boxed_future(|| begin(state, params)).await.map_err(BackendErrorOrString::Plain)?;
            if !adopt_session(txn, &refreshed) {
                let _ = boxed_future(|| dbx_core::query::rollback_manual_transaction(state, &refreshed)).await;
                return Err(BackendErrorOrString::Plain(ABANDONED_MESSAGE.to_string()));
            }
            boxed_future(|| execute_in_session(state, &refreshed, params)).await
        }
        other => other,
    }
}

// ---------------------------------------------------------------------------------------------
// Executor
// ---------------------------------------------------------------------------------------------

impl Executor {
    /// Over an `AppState` that already holds the connections' configs (the fixture `CoreSession`).
    pub fn new(state: Arc<AppState>, storage: Storage) -> Self {
        Self {
            access: Arc::new(StateAccess(state.clone())),
            state,
            storage,
            executions: Executions::default(),
            batch_exec: None,
        }
    }

    /// Over the app's services: saved configs, `ensure_connected` and the password prompt.
    pub fn from_services(services: &Services, prompter: Arc<dyn PasswordPrompter>) -> Self {
        Self {
            state: services.state.clone(),
            storage: services.storage.clone(),
            access: Arc::new(ServicesAccess { services: services.clone(), prompter }),
            executions: Executions::default(),
            batch_exec: None,
        }
    }

    /// Over a caller's [`ConnectionAccess`] (tests that need to hold a run in its connect step).
    pub fn with_access(state: Arc<AppState>, storage: Storage, access: Arc<dyn ConnectionAccess>) -> Self {
        Self { state, storage, access, executions: Executions::default(), batch_exec: None }
    }

    /// Runs Redis batches through `exec` instead of `dbx_app::redis` (the seam of the query-tab tests).
    pub fn with_batch_exec(mut self, exec: Arc<dyn BatchExec>) -> Self {
        self.batch_exec = Some(exec);
        self
    }

    /// A new execution id (`crypto.randomUUID()`).
    pub fn execution_id() -> String {
        uuid::Uuid::new_v4().to_string()
    }

    /// Runs one execution. `progress` gets the `query-batch-progress` events of this execution
    /// (batches of more than one statement, auto-commit only), from a dbx-core thread.
    pub async fn execute(
        &self,
        execution_id: String,
        req: ExecuteRequest,
        progress: impl Fn(QueryBatchProgress) + Send + 'static,
    ) -> ExecuteResponse {
        self.execute_with(execution_id, req, Box::new(progress), None).await
    }

    /// One page of a table-data tab (`executeTabSql` with `tab.mode === "data"`,
    /// `queryStore.ts:6442-6452, 6464-6496`): `req.sql` is already the page (built by
    /// `table_data::sql`), so it is sent as written, with `maxRows = fetchSize = page_limit`
    /// and, on MySQL / PostgreSQL, the result byte cap and the key columns. The rest (connect,
    /// guards of the dispatch, the transaction modes, the timeouts, compaction on the runtime)
    /// is [`Self::execute`]'s path.
    pub async fn execute_table_data(
        &self,
        execution_id: String,
        req: ExecuteRequest,
        page: TableDataPage,
    ) -> ExecuteResponse {
        self.execute_with(execution_id, req, Box::new(|_| {}), Some(page)).await
    }

    async fn execute_with(
        &self,
        execution_id: String,
        req: ExecuteRequest,
        progress: Box<dyn Fn(QueryBatchProgress) + Send>,
        table: Option<TableDataPage>,
    ) -> ExecuteResponse {
        let runtime = match services::runtime() {
            Ok(runtime) => runtime,
            Err(error) => return failed_response(&req, error),
        };
        lock_executions(&self.executions).insert(execution_id.clone(), InFlight::default());
        let this = self.clone();
        let (id, task_id) = (execution_id.clone(), execution_id.clone());
        let fallback = failed_response(&req, "The query task stopped unexpectedly".to_string());
        let task = runtime.spawn(async move {
            let response = this.run(execution_id, req, progress, table).await;
            lock_executions(&this.executions).remove(&task_id);
            response
        });
        let response = task.await;
        if response.is_err() {
            lock_executions(&self.executions).remove(&id);
        }
        response.unwrap_or(fallback)
    }

    async fn run(
        &self,
        execution_id: String,
        req: ExecuteRequest,
        progress: Box<dyn Fn(QueryBatchProgress) + Send>,
        table: Option<TableDataPage>,
    ) -> ExecuteResponse {
        let started = Instant::now();
        let mut resp = ExecuteResponse::new(&req);
        let outcome = self.dispatch(&execution_id, &req, progress, table, &mut resp).await;
        resp.elapsed_ms = started.elapsed().as_millis();
        if let Ok(results) = &outcome {
            if resp.dispatched && !results.iter().any(|result| result.execution_error) {
                resp.refresh = rules::sql_metadata_refresh_target(&req.sql, req.target.schema.as_deref());
                resp.displayed_affected_rows =
                    displayed_result(results).map(|result| result.result.affected_rows as i64);
                if let ([only], Some(limit)) = (results.as_slice(), resp.page.page_limit) {
                    resp.exact_total = rules::exact_total_from_incomplete_page(
                        only.result.rows.len(),
                        only.result.truncated,
                        Some(only.result.has_more),
                        resp.page.use_agent_result_session,
                        Some(limit),
                        resp.page.page_offset,
                    );
                }
            }
        }
        // Everything that reads the driver's rows (the affected rows, the exact total, the sources)
        // is done. The rows are compacted here, on the runtime, so the UI thread never converts
        // them, and the `Vec<Vec<Value>>` is dropped before the response leaves.
        resp.outcome = match outcome {
            Ok(results) => compact_results(results).await,
            Err(error) => Err(error),
        };
        resp
    }

    async fn dispatch(
        &self,
        execution_id: &str,
        req: &ExecuteRequest,
        progress: Box<dyn Fn(QueryBatchProgress) + Send>,
        table: Option<TableDataPage>,
        resp: &mut ExecuteResponse,
    ) -> Result<Vec<ExecuteMultiResult>, BackendErrorOrString> {
        let target = &req.target;
        let Some(mut config) = self.access.config(&target.connection_id).await else {
            return Err(BackendErrorOrString::Plain(format!("Connection not found: {}", target.connection_id)));
        };
        // `requiresDatabaseSelection` is checked by the surface too; no call may reach dbx-core without it.
        if rules::requires_database_selection(Some(&target.database), &config) {
            resp.missing_database = true;
            return Err(BackendErrorOrString::Plain("editor.selectDatabaseRequired".to_string()));
        }
        if let Err(error) = self.access.ensure_connected(config.clone()).await {
            // A connect error can carry the connection's secrets (URL, password): scrub it as the
            // run's other backend errors are (`scrub_error`).
            let configs = self.access.secret_configs(&target.connection_id).await;
            return Err(BackendErrorOrString::Plain(scrub_secrets(&error, &configs)));
        }
        if let Some(live) = self.state.configs.read().await.get(&target.connection_id) {
            config = live.clone();
        }

        let effective = connection_rules::effective_database_type(&config).to_string();
        let db_type = parse_database_type(&effective);
        let manual = matches!(req.txn, TxnMode::Manual { .. });
        let use_manual = manual && supports_transaction(config.db_type.as_str());
        if manual && !use_manual {
            resp.forced_auto_commit = true;
            resp.txn_session = None;
        }

        let use_agent_cursor = effective == "sqlserver"
            && config.driver_profile.as_deref().map(|profile| profile.trim().to_lowercase()).as_deref()
                == Some("sqlserver-legacy");
        resp.page = match &table {
            // A data tab sends its page as built: `pageLimit` / `pageOffset` come from the request
            // (`limitQueryPagination` without a max-rows cap, `QS:6442-6452`), no count SQL.
            Some(_) => PagePlan {
                base_sql: req.sql.clone(),
                sql_to_execute: req.sql.clone(),
                page_sql: None,
                page_limit: Some(req.page_limit.max(1)),
                display_page_limit: Some(req.page_limit.max(1)),
                page_offset: Some(req.page_offset),
                count_sql: None,
                exact_query_row_bound: None,
                use_agent_result_session: use_agent_cursor,
                batch: Vec::new(),
            },
            None => plan_page(
                &req.sql,
                db_type,
                &effective,
                use_agent_cursor,
                req.page_limit,
                req.page_offset,
                req.max_rows,
            ),
        };
        resp.page.base_sql = req.sql.clone();
        // A script the planner does not page as a whole (two or more statements): page each statement.
        let mut batch_limit = None;
        if table.is_none() && BATCH_PAGINATION_OWNER_OVERRIDE && resp.page.page_limit.is_none() && req.page_offset == 0
        {
            if let Some(batch) = plan_batch_pages(&req.sql, db_type, req.page_limit, req.max_rows) {
                resp.page.sql_to_execute = batch.sql_to_execute;
                resp.page.batch = batch.items;
                batch_limit = Some(batch.limit);
            }
        }

        let timeout_secs =
            rules::query_timeout_secs_with_inherit(&config, req.timeout_inherit, req.global_timeout_secs);
        let frontend_secs = rules::frontend_timeout_secs(&resp.page.sql_to_execute, db_type, timeout_secs);
        let schema = connection_query_execution_schema(&config, &target.database, target.schema.as_deref());
        // `connectionQueryExecutionSchema(.., dataMode = true)` (`jdbcDialect.ts:235-237`): a data
        // tab sends no schema (its SQL is qualified), except on a schema-context JDBC dialect.
        let schema_context =
            config.db_type.as_str() == "jdbc" && connection_rules::infer_jdbc_dialect(&config) == Some("databend");
        let schema = if table.is_some() && !schema_context { None } else { schema };
        let table_data = table
            .filter(|_| matches!(effective.as_str(), "mysql" | "postgres"))
            .map(|page| (crate::table_data::sql::TABLE_DATA_RESULT_MAX_BYTES, page.key_columns));
        let params = Params {
            connection_id: target.connection_id.clone(),
            database: execution_database(&config, &target.database, target.catalog.as_deref()),
            schema,
            catalog: target.catalog.clone(),
            sql: resp.page.sql_to_execute.clone(),
            execution_id: execution_id.to_string(),
            client_session_id: req.tab_id.clone(),
            page_limit: resp.page.page_limit,
            batch_limit,
            use_agent_result_session: resp.page.use_agent_result_session,
            max_rows: req.max_rows,
            timeout_secs,
            continue_on_error: req.continue_on_error,
            table_data,
        };

        // Progress only for a batch of several statements that run in auto-commit, on a database
        // that streams batches (`createBatchSqlExecution`, `tab.batchSqlExecution.total > 1`).
        let batch_progress = !use_manual
            && !NON_STREAMING_BATCH_TYPES.contains(&effective.as_str())
            && rules::statement_ranges(&req.sql, db_type).len() > 1;
        let events: Arc<dyn EventSink> = if batch_progress {
            Arc::new(ProgressSink { execution_id: execution_id.to_string(), callback: Mutex::new(progress) })
        } else {
            Arc::new(NoopEventSink)
        };

        let txn = Arc::new(Mutex::new(TxnState {
            session: match &req.txn {
                TxnMode::Manual { session } if use_manual => session.clone(),
                _ => None,
            },
            ..TxnState::default()
        }));
        let state = self.state.clone();
        let task_txn = txn.clone();
        // `currentBeforeDispatch.isCancelling`: Stop during the config load, the connect or the
        // password prompt means nothing is sent.
        if !claim_dispatch(&self.executions, execution_id, use_manual) {
            return Err(BackendErrorOrString::Plain(CANCELLED_BEFORE_DISPATCH_MESSAGE.to_string()));
        }
        resp.dispatched = true;
        let mut task = tokio::spawn(async move {
            // Built on the heap so this poll frame holds neither state machine (`boxed_future`).
            if use_manual {
                boxed_future(|| run_manual(&state, &params, &task_txn, events)).await
            } else {
                boxed_future(|| run_auto(&state, &params, events)).await
            }
        });

        // `withFrontendQueryTimeout`: the race is lost, the backend task keeps running.
        let joined = match rules::frontend_timeout_delay_ms(frontend_secs as f64) {
            Some(delay) => match tokio::time::timeout(Duration::from_millis(delay), &mut task).await {
                Ok(joined) => Some(joined),
                Err(_) => None,
            },
            None => Some((&mut task).await),
        };
        let outcome = match joined {
            Some(Ok(outcome)) => outcome,
            Some(Err(error)) => {
                Err(BackendErrorOrString::Plain(format!("The query task stopped unexpectedly: {error}")))
            }
            None => {
                resp.frontend_timeout_secs = Some(frontend_secs);
                Err(BackendErrorOrString::Plain(format!("The query did not finish within {frontend_secs} seconds")))
            }
        };

        let mut txn_state = {
            let mut txn = txn.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            // Under the same lock as the snapshot: a session the task begins later is not lost
            // between the two, the task rolls it back itself.
            if resp.frontend_timeout_secs.is_some() {
                txn.abandoned = true;
            }
            txn.clone()
        };
        if use_manual {
            if let Err(error) = &outcome {
                apply_txn_failure_rules(&error_message(error), &mut txn_state);
            }
            resp.txn_session = txn_state.session.clone();
            resp.txn_auto_rolled_back = txn_state.auto_rolled_back;
        }
        if txn_state.forced_auto {
            resp.forced_auto_commit = true;
        }
        if let Ok(results) = &outcome {
            let source_database = non_empty(Some(&target.database)).or(config.database.as_deref());
            resp.sources = annotate_result_sources(results, &req.sql, source_database, db_type, req.source_offset);
        }
        outcome
    }

    /// The `AppState` the executor runs on (the editor schema load reads it).
    pub fn state(&self) -> &Arc<AppState> {
        &self.state
    }

    /// The names the toolbar's database select lists (`api.listDatabases` after `ensureConnected`):
    /// raw, before the connection's visibility filters.
    pub async fn list_database_names(&self, config: &ConnectionConfig) -> Result<Vec<String>, String> {
        let (this, config) = (self.clone(), config.clone());
        on_runtime(async move {
            let id = config.id.clone();
            // Connect and listing errors alike can echo the connection's secrets: scrub both.
            let outcome = async {
                this.access.ensure_connected(config).await?;
                let databases = dbx_core::schema::list_databases_core(&this.state, &id).await?;
                Ok::<_, String>(databases.into_iter().map(|database| database.name).collect::<Vec<_>>())
            }
            .await;
            match outcome {
                Ok(names) => Ok(names),
                Err(error) => Err(scrub_secrets(&error, &this.access.secret_configs(&id).await)),
            }
        })
        .await?
    }

    /// The names the toolbar's schema select lists (`api.listSchemas` after `ensureConnected`).
    pub async fn list_schema_names(&self, config: &ConnectionConfig, database: &str) -> Result<Vec<String>, String> {
        let (this, config, database) = (self.clone(), config.clone(), database.to_string());
        on_runtime(async move {
            let id = config.id.clone();
            let outcome = async {
                this.access.ensure_connected(config).await?;
                dbx_core::schema::list_schemas_core(&this.state, &id, &database).await
            }
            .await;
            match outcome {
                Ok(schemas) => Ok(schemas),
                Err(error) => Err(scrub_secrets(&error, &this.access.secret_configs(&id).await)),
            }
        })
        .await?
    }

    /// `cancelTabExecution`'s backend call: `cancel_query` raced against 10 s. `Ok(false)` means
    /// nothing was registered (the run finished, or never dispatched): the tab leaves the
    /// executing state. `Err` becomes an error result.
    ///
    /// The execution is marked cancelled first, so one still connecting is never dispatched
    /// (`queryStore.ts:6458-6462`). Everything, the 10 s timer included, runs on the dbx-core
    /// runtime: this may be awaited from the GPUI foreground.
    pub async fn cancel(&self, execution_id: &str) -> Result<bool, String> {
        mark_cancelled(&self.executions, execution_id);
        let (state, executions) = (self.state.clone(), self.executions.clone());
        let execution_id = execution_id.to_string();
        let request = async move {
            let deadline = Instant::now() + CANCEL_REGISTRATION_GRACE;
            loop {
                if dbx_app::query::cancel_query(&state, &execution_id).await {
                    return true;
                }
                // Dispatched a moment ago: `execute_multi` has not registered the id yet.
                if !awaits_registration(&executions, &execution_id) || Instant::now() >= deadline {
                    return false;
                }
                tokio::time::sleep(CANCEL_RETRY_INTERVAL).await;
            }
        };
        match on_runtime(async move { tokio::time::timeout(CANCEL_QUERY_TIMEOUT, request).await }).await {
            Ok(Ok(canceled)) => Ok(canceled),
            Ok(Err(_elapsed)) => Err(CANCEL_TIMEOUT_MESSAGE.to_string()),
            Err(error) => Err(error),
        }
    }

    /// `commitTransaction`.
    pub async fn commit(&self, txn: &str) -> Result<QueryResult, String> {
        let (state, txn) = (self.state.clone(), txn.to_string());
        on_runtime(async move { dbx_core::query::commit_manual_transaction(&state, &txn).await }).await?
    }

    /// `rollbackTransaction`.
    pub async fn rollback(&self, txn: &str) -> Result<QueryResult, String> {
        let (state, txn) = (self.state.clone(), txn.to_string());
        on_runtime(async move { dbx_core::query::rollback_manual_transaction(&state, &txn).await }).await?
    }

    /// `closeTab` for a query tab (`queryStore.ts:3454`): roll back an open transaction, cancel the
    /// tab's running execution, close the tab's client sessions
    /// (`closeClientConnectionSession`, `:1418`). Failures are ignored, as `void` calls in Vue.
    pub async fn close_tab_session(&self, tab_id: &str, target: &QueryTarget, txn: Option<&str>) {
        if let Some(txn) = txn {
            let _ = self.rollback(txn).await;
        }
        let state = self.state.clone();
        let tab = tab_id.to_string();
        let _ = on_runtime(async move { state.running_queries.cancel_client_session(&tab) }).await;
        self.close_client_sessions(tab_id, target).await;
    }

    /// `closeClientConnectionSession` (`queryStore.ts:1418`): closes the tab's client-session pools
    /// on `target` (the tab's own and its background ones). A target change does this for the old
    /// target; running queries are not cancelled.
    pub async fn close_client_sessions(&self, tab_id: &str, target: &QueryTarget) {
        let (state, access) = (self.state.clone(), self.access.clone());
        let (tab_id, target) = (tab_id.to_string(), target.clone());
        on_runtime(async move {
            let config = access.config(&target.connection_id).await;
            let database = match &config {
                Some(config) => execution_database(config, &target.database, target.catalog.as_deref()),
                None => target.database.clone(),
            };
            let database = query_session_database(&database, target.catalog.as_deref());
            let mut sessions = vec![tab_id.clone()];
            sessions.extend(BACKGROUND_CLIENT_SESSION_SUFFIXES.iter().map(|suffix| format!("{tab_id}:{suffix}")));
            for session in sessions {
                let _ = state.close_client_session_pool(&target.connection_id, database, &session).await;
            }
        })
        .await
        .ok();
    }

    /// `historyStore.add` -> `Storage::save_history_entry`. Errors are logged, never shown; the
    /// connection's secrets (live and saved) are scrubbed from the error text first. The lookup
    /// and the write run on the dbx-core runtime; a row without an error reads no secret.
    pub async fn save_history(&self, mut entry: HistoryEntry) {
        let (storage, access) = (self.storage.clone(), self.access.clone());
        let saved = on_runtime(async move {
            if entry.error.is_some() || entry.details_json.is_some() {
                let configs = access.secret_configs(&entry.connection_id).await;
                if let Some(error) = entry.error.take() {
                    entry.error = Some(scrub_secrets(&error, &configs));
                }
                // A data change row repeats its error in `details_json.error`: scrub every string
                // there too, so no caller can persist a secret through the details.
                if let Some(details) = entry.details_json.take() {
                    entry.details_json = Some(scrub_details_json(&details, &configs));
                }
            }
            storage.save_history_entry(&entry).await
        })
        .await;
        if let Err(error) = saved.and_then(|result| result) {
            eprintln!("DBX_GPUI history-save-failed: {error}");
        }
    }
}

/// `Number(rows[0][0])` of a count result, when it is a finite count (`QS:5586-5587`).
fn count_of(result: &QueryResult) -> Option<u64> {
    let cell = result.rows.first().and_then(|row| row.first())?;
    let total = rules::js_number(cell)?;
    (total.is_finite() && total >= 0.).then_some(total as u64)
}

impl Executor {
    /// `countTabResultRows` (`queryStore.ts:5560-5593`): runs the result's `count_sql` on `target`.
    ///
    /// - With the tab's manual transaction open (`txn`), the count runs inside it
    ///   (`execute_in_manual_transaction`, max 1 row), so it sees what the transaction changed and
    ///   is never sent around it. A session that belongs to another target is refused (the
    ///   surface rolls such a session back on every target change; this is the defence in depth).
    /// - Otherwise it runs through `execute_query` with `max_rows 1`, the connection's query timeout
    ///   and the isolated client session `<tab>:count`, which is closed afterwards. A SQL Server
    ///   count over a local temp table keeps the tab's own session.
    ///
    /// Everything runs on the dbx-core runtime: this may be awaited from the GPUI foreground.
    /// `Ok(None)` when the answer is not a count.
    pub async fn count(
        &self,
        target: &QueryTarget,
        count_sql: &str,
        tab_id: &str,
        txn: Option<&str>,
        global_timeout_secs: u64,
        timeout_inherit: bool,
    ) -> Result<Option<u64>, String> {
        let (state, access) = (self.state.clone(), self.access.clone());
        let (target, sql, tab_id, txn) =
            (target.clone(), count_sql.to_string(), tab_id.to_string(), txn.map(str::to_string));
        on_runtime(async move {
            let config = access
                .config(&target.connection_id)
                .await
                .ok_or_else(|| format!("Connection not found: {}", target.connection_id))?;
            if let Some(session) = txn {
                // The database the run began the transaction on (`Params.database`).
                let database = execution_database(&config, &target.database, target.catalog.as_deref());
                let belongs = {
                    // The read guard is dropped before any await below.
                    let sessions = state.transaction_sessions.read().await;
                    sessions
                        .get(&session)
                        .is_none_or(|open| open.connection_id == target.connection_id && open.database == database)
                };
                if !belongs {
                    return Err("The transaction belongs to another connection or database".to_string());
                }
                let results = dbx_core::query::execute_in_manual_transaction_with_options(
                    &state,
                    &session,
                    &sql,
                    &database,
                    target.schema.as_deref(),
                    ManualTransactionExecutionOptions { max_rows: Some(1), ..Default::default() },
                )
                .await?;
                let result = results
                    .iter()
                    .find(|item| !item.result.columns.is_empty())
                    .or_else(|| results.last())
                    .map(|item| &item.result);
                return Ok(result.and_then(count_of));
            }
            let effective = connection_rules::effective_database_type(&config).to_string();
            let shared = crate::grid::pagination::sql_server_count_uses_local_temp_table(&effective, &sql);
            let client_session = if shared { tab_id.clone() } else { format!("{tab_id}:count") };
            let timeout = rules::query_timeout_secs_with_inherit(&config, timeout_inherit, global_timeout_secs);
            let request = dbx_app::query::ExecuteQueryRequest {
                connection_id: target.connection_id.clone(),
                database: target.database.clone(),
                sql,
                schema: target.schema.clone(),
                catalog: target.catalog.clone(),
                execution_id: None,
                max_rows: Some(1),
                fetch_size: None,
                page_size: None,
                row_offset: None,
                result_session_id: None,
                client_session_id: Some(client_session.clone()),
                timeout_secs: Some(timeout),
                execution_mode: None,
            };
            let outcome = dbx_app::query::execute_query(&state, request).await;
            if !shared {
                // `closeClientSessionId` in the `finally` (failures are only logged in Vue).
                let database = query_session_database(&target.database, target.catalog.as_deref());
                let _ = state.close_client_session_pool(&target.connection_id, database, &client_session).await;
            }
            let result = outcome.map_err(|error| error.detail().unwrap_or(error.code()).to_string())?;
            Ok(count_of(&result))
        })
        .await?
    }
}

/// The result the tab shows after a successful run (`activeResultIndex`): the only result, or the
/// first one with columns.
fn displayed_result(results: &[ExecuteMultiResult]) -> Option<&ExecuteMultiResult> {
    if results.len() > 1 {
        results.iter().find(|result| !result.result.columns.is_empty()).or_else(|| results.first())
    } else {
        results.first()
    }
}

fn failed_response(req: &ExecuteRequest, message: String) -> ExecuteResponse {
    let mut resp = ExecuteResponse::new(req);
    resp.outcome = Err(BackendErrorOrString::Plain(message));
    resp
}

/// Runs `future` on the dbx-core runtime, so it can be awaited from any executor.
async fn on_runtime<T: Send + 'static>(
    future: impl std::future::Future<Output = T> + Send + 'static,
) -> Result<T, String> {
    let runtime = services::runtime()?;
    runtime.spawn(future).await.map_err(|error| format!("dbx-core task failed: {error}"))
}

// ---------------------------------------------------------------------------------------------
// Grid save (P2.6 Task 6): the backend half of `saveChanges` (`useDataGridEditor.ts:1820-2016`)
// ---------------------------------------------------------------------------------------------

/// The manual transaction `session` runs on `connection_id` / `database` (an unknown session
/// counts as matching: running in it fails with "session not found").
async fn session_belongs(state: &AppState, session: &str, connection_id: &str, database: &str) -> bool {
    // The read guard is dropped before the caller awaits anything else.
    let sessions = state.transaction_sessions.read().await;
    sessions.get(session).is_none_or(|open| open.connection_id == connection_id && open.database == database)
}

const FOREIGN_TRANSACTION_MESSAGE: &str = "The transaction belongs to another connection or database";

impl Executor {
    /// The connection's config (the live one when connected, else the saved one), for the save's
    /// read-only and production checks. Runs on the dbx-core runtime.
    pub async fn connection_config(&self, connection_id: &str) -> Option<ConnectionConfig> {
        let (access, id) = (self.access.clone(), connection_id.to_string());
        on_runtime(async move { access.config(&id).await }).await.ok().flatten()
    }

    /// `connectionStore.ensureConnected(connectionId)` through the executor's [`ConnectionAccess`]
    /// (the structure editor's metadata loads, P3.3 Task 4). Runs on the dbx-core runtime.
    pub async fn ensure_connected(&self, connection_id: &str) -> Result<(), String> {
        let (access, id) = (self.access.clone(), connection_id.to_string());
        on_runtime(async move {
            let config = access.config(&id).await.ok_or_else(|| format!("Connection not found: {id}"))?;
            access.ensure_connected(config).await.map(|_| ())
        })
        .await?
    }

    /// Replaces the connection's secrets in `text` (an error shown in the grid's save banner).
    pub async fn scrub_error(&self, connection_id: &str, text: String) -> String {
        let (access, id) = (self.access.clone(), connection_id.to_string());
        let scrubbed = on_runtime(async move {
            let configs = access.secret_configs(&id).await;
            scrub_secrets(&text, &configs)
        })
        .await;
        // Without the runtime nothing can be looked up: show no backend text at all.
        scrubbed.unwrap_or_default()
    }

    /// Connects (as `dispatch` does) and returns the session database of a save: a data tab's
    /// `executionDatabase` (`dataTabExecutionDatabase`, `CA:2347`), a query result's own database.
    async fn grid_save_database(&self, target: &QueryTarget, data_tab: bool) -> Result<String, String> {
        let config = self
            .access
            .config(&target.connection_id)
            .await
            .ok_or_else(|| format!("Connection not found: {}", target.connection_id))?;
        self.access.ensure_connected(config.clone()).await?;
        let config = self.state.configs.read().await.get(&target.connection_id).cloned().unwrap_or(config);
        Ok(if data_tab {
            execution_database(&config, &target.database, target.catalog.as_deref())
        } else {
            target.database.clone()
        })
    }

    /// One keyless guard of `verifyKeylessGuards` (`useDataGridEditor.ts:1563-1585`): the first cell
    /// of the count, run inside the tab's manual transaction when there is one
    /// (`execute_in_manual_transaction`, max 1 row, the first result with columns), else through
    /// `execute_query` (`api.executeQuery(connectionId, database, sql, executionSchema)`).
    /// `Ok(None)` when the answer has no cell.
    pub async fn grid_save_guard_count(
        &self,
        target: &QueryTarget,
        data_tab: bool,
        sql: &str,
        schema: Option<String>,
        manual_txn: Option<&str>,
    ) -> Result<Option<Value>, String> {
        let (this, target, sql, txn) = (self.clone(), target.clone(), sql.to_string(), manual_txn.map(str::to_string));
        on_runtime(async move {
            let database = this.grid_save_database(&target, data_tab).await?;
            if let Some(session) = txn {
                if !session_belongs(&this.state, &session, &target.connection_id, &database).await {
                    return Err(FOREIGN_TRANSACTION_MESSAGE.to_string());
                }
                let results = dbx_core::query::execute_in_manual_transaction_with_options(
                    &this.state,
                    &session,
                    &sql,
                    &database,
                    schema.as_deref(),
                    ManualTransactionExecutionOptions { max_rows: Some(1), ..Default::default() },
                )
                .await?;
                let result = results
                    .iter()
                    .find(|item| !item.result.columns.is_empty())
                    .or_else(|| results.last())
                    .map(|item| &item.result);
                return Ok(result.and_then(|result| result.rows.first()).and_then(|row| row.first()).cloned());
            }
            let request = dbx_app::query::ExecuteQueryRequest {
                connection_id: target.connection_id.clone(),
                database,
                sql,
                schema,
                catalog: None,
                execution_id: None,
                max_rows: None,
                fetch_size: None,
                page_size: None,
                row_offset: None,
                result_session_id: None,
                client_session_id: None,
                timeout_secs: None,
                execution_mode: None,
            };
            let result = dbx_app::query::execute_query(&this.state, request)
                .await
                .map_err(|error| error.detail().unwrap_or(error.code()).to_string())?;
            Ok(result.rows.first().and_then(|row| row.first()).cloned())
        })
        .await?
    }

    /// The execute step of `saveChanges` (`useDataGridEditor.ts:1949-1987`); the affected rows.
    ///
    /// - [`ExecPath::ManualTransaction`]: the statements joined with `;\n` inside the tab's open
    ///   transaction (`execute_in_manual_transaction`), never around it; the affected rows summed.
    ///   A session that belongs to another connection or database is refused.
    /// - [`ExecPath::Transaction`]: `execute_statements_in_transaction` (`execute_in_transaction`;
    ///   Vue sends no catalog).
    /// - [`ExecPath::OneByOne`]: `execute_statements` (`execute_batch`, no timeout).
    ///
    /// dbx-core enforces the read-only gate on every path. Runs on the dbx-core runtime.
    pub async fn execute_grid_save(
        &self,
        target: &QueryTarget,
        data_tab: bool,
        statements: Vec<String>,
        schema: Option<String>,
        path: crate::grid::edit::save::ExecPath,
    ) -> Result<i64, String> {
        use crate::grid::edit::save::ExecPath;
        let (this, target) = (self.clone(), target.clone());
        on_runtime(async move {
            let database = this.grid_save_database(&target, data_tab).await?;
            let state = &this.state;
            match path {
                ExecPath::ManualTransaction(session) => {
                    if !session_belongs(state, &session, &target.connection_id, &database).await {
                        return Err(FOREIGN_TRANSACTION_MESSAGE.to_string());
                    }
                    let results = dbx_core::query::execute_in_manual_transaction_with_options(
                        state,
                        &session,
                        &statements.join(";\n"),
                        &database,
                        schema.as_deref(),
                        ManualTransactionExecutionOptions::default(),
                    )
                    .await?;
                    Ok(results.iter().map(|item| item.result.affected_rows as i64).sum())
                }
                ExecPath::Transaction => dbx_core::query::execute_statements_in_transaction(
                    state,
                    &target.connection_id,
                    &database,
                    &statements,
                    schema.as_deref(),
                    None,
                )
                .await
                .map(|result| result.affected_rows as i64),
                ExecPath::OneByOne => dbx_core::query::execute_statements(
                    state,
                    &target.connection_id,
                    &database,
                    &statements,
                    schema.as_deref(),
                    None,
                )
                .await
                .map(|result| result.affected_rows as i64),
            }
        })
        .await?
    }

    /// `api.executeScript(connectionId, database, sql)` (`commands/query.rs:256-285`): connects as
    /// `dispatch` does, splits the script for the connection's dialect and runs the statements one
    /// by one (`execute_statements`, no timeout); the affected rows. The History panel's rollback
    /// runs its stored script through this, after [`super::guards::check_before_run_from`].
    /// Runs on the dbx-core runtime.
    pub async fn execute_script(&self, target: &QueryTarget, sql: String) -> Result<i64, String> {
        let (this, target) = (self.clone(), target.clone());
        on_runtime(async move {
            let database = this.grid_save_database(&target, false).await?;
            let db_type = this.state.configs.read().await.get(&target.connection_id).map(|config| config.db_type);
            let statements = match db_type {
                Some(db_type) => dbx_core::sql::split_sql_statements_for_database(&sql, db_type),
                None => dbx_core::sql::split_sql_statements(&sql),
            };
            dbx_core::query::execute_statements(
                &this.state,
                &target.connection_id,
                &database,
                &statements,
                target.schema.as_deref(),
                None,
            )
            .await
            .map(|result| result.affected_rows as i64)
        })
        .await?
    }

    /// `api.executeQuery(connectionId, database, sql, schema, executionId, { timeoutSecs })`
    /// (`SidebarTreeRuntimeHost.vue:3067`): connects as [`Self::execute_script`] does and runs `sql`
    /// through `execute_query`, registered under `execution_id` so `cancel` can stop it; the
    /// affected rows. The error is the backend's message with the connection's secrets scrubbed.
    /// Runs on the dbx-core runtime.
    pub async fn execute_statement(
        &self,
        target: &QueryTarget,
        sql: String,
        execution_id: Option<String>,
        timeout_secs: Option<u64>,
    ) -> Result<i64, String> {
        self.execute_statement_detailed(target, sql, execution_id, timeout_secs)
            .await
            .map_err(|failure| failure.message)
    }

    /// [`Self::execute_statement`] with the backend's structured code kept beside the scrubbed message
    /// (`normalizeBackendError(error)`, `useSidebarTableMutationRuntime.ts:508`): its message key and
    /// `stage` parameter only, never its text.
    pub async fn execute_statement_detailed(
        &self,
        target: &QueryTarget,
        sql: String,
        execution_id: Option<String>,
        timeout_secs: Option<u64>,
    ) -> Result<i64, super::guarded::RunFailure> {
        let (this, target) = (self.clone(), target.clone());
        let connection_id = target.connection_id.clone();
        let outcome = on_runtime(async move {
            let database = this.grid_save_database(&target, false).await.map_err(|text| (text, None))?;
            let request = dbx_app::query::ExecuteQueryRequest {
                connection_id: target.connection_id.clone(),
                database,
                sql,
                schema: target.schema.clone(),
                catalog: target.catalog.clone(),
                execution_id,
                max_rows: None,
                fetch_size: None,
                page_size: None,
                row_offset: None,
                result_session_id: None,
                client_session_id: None,
                timeout_secs,
                execution_mode: None,
            };
            dbx_app::query::execute_query(&this.state, request)
                .await
                .map(|result| result.affected_rows as i64)
                .map_err(|error| (error.detail().unwrap_or(error.code()).to_string(), Some(failure_code(&error))))
        })
        .await
        .map_err(|text| (text, None))
        .and_then(|outcome| outcome);
        match outcome {
            Ok(rows) => Ok(rows),
            Err((text, code)) => {
                Err(super::guarded::RunFailure { message: self.scrub_error(&connection_id, text).await, code })
            }
        }
    }

    /// Connects as [`Self::execute_script`] does, then runs `call(state, session database)` on the
    /// dbx-core runtime (the call is built on the heap); an error has the connection's secrets
    /// scrubbed, as [`Self::execute_statement`]'s does. The structure editor's calls (P3.3 Task 6).
    async fn run_connected<T, F>(
        &self,
        target: &QueryTarget,
        call: impl FnOnce(Arc<AppState>, String) -> F + Send + 'static,
    ) -> Result<T, String>
    where
        T: Send + 'static,
        F: std::future::Future<Output = Result<T, String>> + Send + 'static,
    {
        let (this, target) = (self.clone(), target.clone());
        let connection_id = target.connection_id.clone();
        let outcome = on_runtime(async move {
            let database = this.grid_save_database(&target, false).await?;
            Box::pin(call(this.state.clone(), database)).await
        })
        .await
        .and_then(|outcome| outcome);
        match outcome {
            Ok(value) => Ok(value),
            Err(text) => Err(self.scrub_error(&connection_id, text).await),
        }
    }

    /// Tauri `execute_batch` (`commands/query.rs:243-253`, `api.executeBatch(connectionId, database,
    /// statements, schema, timeoutSecs)`): `execute_statements` with the target's schema and the
    /// timeout, after the connect; the affected rows.
    pub async fn execute_batch(
        &self,
        target: &QueryTarget,
        statements: Vec<String>,
        timeout_secs: Option<u64>,
    ) -> Result<Option<i64>, String> {
        let (id, schema) = (target.connection_id.clone(), target.schema.clone());
        self.run_connected(target, move |state, database| async move {
            dbx_core::query::execute_statements(&state, &id, &database, &statements, schema.as_deref(), timeout_secs)
                .await
                .map(|result| Some(result.affected_rows as i64))
        })
        .await
    }

    /// Tauri `execute_in_transaction` (`commands/query.rs:283-300`, `api.executeInTransaction(connectionId,
    /// database, statements, schema, catalog)`): `execute_statements_in_transaction` with the target's
    /// schema and catalog, after the connect, as [`Self::execute_script`] does. The Informix object
    /// source save (P3.5 Task 4, `objectSourceEditor.ts:80-85`). The error has the connection's
    /// secrets scrubbed.
    pub async fn execute_in_transaction(&self, target: &QueryTarget, statements: Vec<String>) -> Result<(), String> {
        let (id, schema, catalog) = (target.connection_id.clone(), target.schema.clone(), target.catalog.clone());
        self.run_connected(target, move |state, database| async move {
            dbx_core::query::execute_statements_in_transaction(
                &state,
                &id,
                &database,
                &statements,
                schema.as_deref(),
                catalog.as_deref(),
            )
            .await
            .map(|_| ())
        })
        .await
    }

    /// `api.executeMultiWithProgress(connectionId, database, sql, onProgress, schema?, options?)`
    /// (`tauri.ts:1552-1583`): the Tauri `execute_multi` under a fresh execution id, after the connect,
    /// with the target's schema and catalog and `options`; `progress` gets that execution's
    /// `query-batch-progress` events, from a dbx-core thread. The error is the backend's message with the
    /// connection's secrets scrubbed. The batch table drop (P3.2 Task 3) passes no options.
    pub async fn execute_multi_statements(
        &self,
        target: &QueryTarget,
        sql: String,
        options: MultiOptions,
        progress: impl Fn(QueryBatchProgress) + Send + 'static,
    ) -> Result<Vec<ExecuteMultiResult>, String> {
        let execution_id = Self::execution_id();
        let events: Arc<dyn EventSink> =
            Arc::new(ProgressSink { execution_id: execution_id.clone(), callback: Mutex::new(Box::new(progress)) });
        let (id, schema, catalog) = (target.connection_id.clone(), target.schema.clone(), target.catalog.clone());
        self.run_connected(target, move |state, database| async move {
            let request = ExecuteMultiRequest {
                connection_id: id,
                database,
                sql,
                schema,
                catalog,
                execution_id: Some(execution_id),
                max_rows: options.max_rows,
                timeout_secs: options.timeout_secs,
                continue_on_error: Some(options.continue_on_error),
                ..Default::default()
            };
            dbx_app::query::execute_multi(&state, request, events)
                .await
                .map_err(|error| error.detail().unwrap_or(error.code()).to_string())
        })
        .await
    }

    /// `api.executeQuery(connectionId, database, sql, schema, undefined, { maxRows })` for a read whose
    /// rows the caller needs (P3.2 Task 7: the charset metadata, a database's properties, a comment,
    /// the rename preflight): connects as [`Self::execute_script`] does and runs `sql` through
    /// `execute_query` with the target's schema and catalog. The error is the backend's message with
    /// the connection's secrets scrubbed.
    pub async fn query_rows(
        &self,
        target: &QueryTarget,
        sql: String,
        max_rows: Option<usize>,
    ) -> Result<QueryResult, String> {
        let (id, schema, catalog) = (target.connection_id.clone(), target.schema.clone(), target.catalog.clone());
        self.run_connected(target, move |state, database| async move {
            let request = dbx_app::query::ExecuteQueryRequest {
                connection_id: id,
                database,
                sql,
                schema,
                catalog,
                max_rows,
                ..Default::default()
            };
            dbx_app::query::execute_query(&state, request)
                .await
                .map_err(|error| error.detail().unwrap_or(error.code()).to_string())
        })
        .await
    }

    /// Tauri `apply_sqlite_table_structure_change` (`commands/query.rs:661-676`): the native-SQLite
    /// rebuild, refused by dbx-core when the table changed since `schema_revision` was previewed.
    pub async fn apply_sqlite_table_structure_change(
        &self,
        target: &QueryTarget,
        options: TableStructureSqlOptions,
        schema_revision: String,
    ) -> Result<Option<i64>, String> {
        let id = target.connection_id.clone();
        self.run_connected(target, move |state, database| async move {
            dbx_core::table_structure_sql::apply_sqlite_table_structure_change(
                &state,
                &id,
                &database,
                options,
                &schema_revision,
            )
            .await
            .map(|result| Some(result.affected_rows as i64))
        })
        .await
    }

    /// Tauri `preview_sqlite_table_structure_change` (`commands/query.rs:650-659`): the rebuild
    /// statements and the table's schema revision.
    pub async fn preview_sqlite_table_structure_change(
        &self,
        target: &QueryTarget,
        options: TableStructureSqlOptions,
    ) -> Result<SqliteTableStructurePreview, String> {
        let id = target.connection_id.clone();
        self.run_connected(target, move |state, database| async move {
            dbx_core::table_structure_sql::preview_sqlite_table_structure_change(&state, &id, &database, options).await
        })
        .await
    }

    /// Tauri `list_invalid_indexes` (`commands/schema.rs:538-546`, `api.listInvalidIndexes`): the
    /// table's PostgreSQL indexes left INVALID by a cancelled concurrent build; `[]` elsewhere.
    pub async fn list_invalid_indexes(
        &self,
        target: &QueryTarget,
        schema: String,
        table: String,
    ) -> Result<Vec<String>, String> {
        let id = target.connection_id.clone();
        self.run_connected(target, move |state, database| async move {
            dbx_core::schema::list_invalid_indexes_core(&state, &id, &database, &schema, &table).await
        })
        .await
    }

    /// `api.getObjectSource(connectionId, database, schema, name, objectType, signature)` after
    /// `ensureConnected`: the DDL of a view, routine, trigger or event. The argument list is
    /// `get_object_source_core`'s, so P3.5's `CoreObjectSourceBackend` calls this method too; the
    /// routine rename passes `relation_name: None`. Runs on the dbx-core runtime.
    #[allow(clippy::too_many_arguments)]
    pub async fn object_source(
        &self,
        config: &ConnectionConfig,
        database: &str,
        schema: &str,
        name: &str,
        object_type: dbx_core::db::ObjectSourceKind,
        signature: Option<&str>,
        relation_name: Option<&str>,
    ) -> Result<dbx_core::db::ObjectSource, String> {
        let this = self.clone();
        let config = config.clone();
        let (database, schema, name) = (database.to_string(), schema.to_string(), name.to_string());
        let (signature, relation_name) = (signature.map(str::to_string), relation_name.map(str::to_string));
        let connection_id = config.id.clone();
        let outcome = on_runtime(async move {
            let id = config.id.clone();
            this.access.ensure_connected(config).await?;
            dbx_core::schema::get_object_source_core(
                &this.state,
                &id,
                &database,
                &schema,
                &name,
                object_type,
                signature.as_deref(),
                relation_name.as_deref(),
            )
            .await
        })
        .await
        .and_then(|outcome| outcome);
        // The routine rename shows this text inline: scrubbed, as `run_connected`'s errors are.
        match outcome {
            Ok(source) => Ok(source),
            Err(text) => Err(self.scrub_error(&connection_id, text).await),
        }
    }
}

/// The part of a backend error `isQueryTimeoutErrorMessage` reads (`queryError.ts:20-22`): its
/// message key and its lower-cased `stage` parameter.
fn failure_code(error: &BackendError) -> super::guarded::FailureCode {
    let stage = match error.message_params().get("stage") {
        Some(dbx_core::backend_error::BackendMessageParam::String(stage)) => Some(stage.to_lowercase()),
        _ => None,
    };
    super::guarded::FailureCode { message_key: error.message_key().to_string(), stage }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> QueryTarget {
        QueryTarget { connection_id: "c1".into(), database: "main".into(), schema: None, catalog: None }
    }

    #[test]
    fn iso_timestamp_has_milliseconds_and_z() {
        assert_eq!(iso_timestamp_ms(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
        // 2024-02-29T12:34:56.789Z
        let at = UNIX_EPOCH + Duration::from_millis(1_709_210_096_789);
        assert_eq!(iso_timestamp_ms(at), "2024-02-29T12:34:56.789Z");
        let now = iso_timestamp_ms(SystemTime::now());
        assert_eq!(now.len(), 24);
        assert!(now.ends_with('Z') && now.as_bytes()[10] == b'T');
    }

    #[test]
    fn history_entry_fields() {
        let ok = history_entry(&target(), "Conn", "insert into t values (1)", 7, None, Some(1));
        assert!(ok.success && ok.error.is_none());
        assert_eq!(ok.affected_rows, Some(1));
        assert_eq!(ok.activity_kind, "data_change");
        assert_eq!(ok.operation, "INSERT");
        assert_eq!(ok.connection_id, "c1");
        assert_eq!(ok.database, "main");
        assert_eq!(ok.execution_time_ms, 7);
        assert_eq!(ok.id.len(), 36);

        let failed = history_entry(&target(), "Conn", "select * from nope", 3, Some("boom".into()), Some(9));
        assert!(!failed.success);
        assert_eq!(failed.error.as_deref(), Some("boom"));
        assert_eq!(failed.affected_rows, None, "affected rows only on success");
        assert_eq!(failed.activity_kind, "query");
    }

    #[test]
    fn sql_server_use_statements() {
        assert_eq!(sql_server_use_database_from_statement("USE [my]]db];").as_deref(), Some("my]db"));
        assert_eq!(sql_server_use_database_from_statement("-- c\nuse \"a\"\"b\"").as_deref(), Some("a\"b"));
        assert_eq!(sql_server_use_database_from_statement("/* x */ USE shop").as_deref(), Some("shop"));
        assert_eq!(sql_server_use_database_from_statement("select 1"), None);
        assert_eq!(sql_server_use_database_from_statement("/* open"), None);
    }

    #[test]
    fn sql_server_leading_use_script_needs_only_use_statements_before_the_query() {
        let script = sql_server_leading_use_script("USE shop;\nSELECT * FROM t").expect("script");
        assert_eq!(script.database, "shop");
        assert_eq!(script.query_sql, "SELECT * FROM t");
        assert!(sql_server_leading_use_script("SELECT 1;\nSELECT 2").is_none());
        assert!(sql_server_leading_use_script("SELECT 2").is_none());
        let replaced = replace_sql_server_leading_use_query(
            "USE shop;\nSELECT * FROM t",
            &script,
            "SELECT * FROM t ORDER BY 1 OFFSET 0 ROWS",
        );
        assert_eq!(replaced, "USE shop;\nSELECT * FROM t ORDER BY 1 OFFSET 0 ROWS");
    }

    #[test]
    fn transaction_failure_rules() {
        let mut idle = TxnState { session: Some("s".into()), ..TxnState::default() };
        apply_txn_failure_rules("Transaction was auto-rolled back due to 5 minutes of inactivity", &mut idle);
        assert_eq!((idle.session, idle.auto_rolled_back), (None, true));

        let mut disposed = TxnState { session: Some("s".into()), auto_rolled_back: true, ..TxnState::default() };
        apply_txn_failure_rules("current transaction is aborted, statement rolled back", &mut disposed);
        assert_eq!((disposed.session, disposed.auto_rolled_back), (None, false));

        let mut other = TxnState { session: Some("s".into()), ..TxnState::default() };
        apply_txn_failure_rules("syntax error", &mut other);
        assert_eq!(other.session.as_deref(), Some("s"));
    }

    #[test]
    fn transaction_support_follows_vue() {
        assert!(supports_transaction("postgres") && supports_transaction("mysql"));
        assert!(!supports_transaction("sqlite") && !supports_transaction("sqlserver"));
    }

    #[test]
    fn secrets_are_scrubbed() {
        let config: ConnectionConfig = serde_json::from_value(serde_json::json!({
            "id": "c1", "name": "n", "db_type": "postgres", "host": "h", "port": 1, "username": "u", "password": "S3cr3t-p24",
        }))
        .unwrap();
        assert_eq!(
            scrub_secrets("login failed for S3cr3t-p24 twice S3cr3t-p24", &[config]),
            "login failed for *** twice ***"
        );
    }

    /// A prompt-only password (`save_password: false`), an SSH passphrase, the connection string
    /// and a URL in the message are all scrubbed.
    #[test]
    fn every_connection_secret_is_scrubbed() {
        let config: ConnectionConfig = serde_json::from_value(serde_json::json!({
            "id": "c1", "name": "n", "db_type": "postgres", "host": "h", "port": 1, "username": "u",
            "password": "Typed-Only-77", "save_password": false,
            "connection_string": "postgresql://u:Conn-Str-88@h:5432/app",
            "transport_layers": [
                { "type": "ssh", "id": "hop1", "host": "j", "password": "Ssh-Pass-11", "key_passphrase": "Key-Phrase-22" }
            ],
        }))
        .unwrap();
        let text =
            "auth failed (Typed-Only-77) via Ssh-Pass-11 / Key-Phrase-22 for postgresql://u:Conn-Str-88@h:5432/app \
                    and mysql://root:Url-Pw-33@x/db";
        let scrubbed = scrub_secrets(text, &[config]);
        for secret in ["Typed-Only-77", "Ssh-Pass-11", "Key-Phrase-22", "Conn-Str-88", "Url-Pw-33"] {
            assert!(!scrubbed.contains(secret), "{secret} left in {scrubbed}");
        }
        assert!(scrubbed.starts_with("auth failed (***)"), "{scrubbed}");
    }

    /// Review A1: a data change row's `details_json.error` is scrubbed like `error`; details
    /// without a secret keep their exact text (Vue's key order).
    #[test]
    fn history_details_json_is_scrubbed() {
        let config: ConnectionConfig = serde_json::from_value(serde_json::json!({
            "id": "c1", "name": "n", "db_type": "postgres", "host": "h", "port": 1, "username": "u",
            "password": "Details-Pw-91",
        }))
        .expect("config");
        let configs = [config];
        let details = r#"{"table":"t","inserted_rows":0,"error":"denied for Details-Pw-91"}"#;
        let scrubbed = scrub_details_json(details, &configs);
        assert!(!scrubbed.contains("Details-Pw-91"), "{scrubbed}");
        assert_eq!(scrubbed, r#"{"table":"t","inserted_rows":0,"error":"denied for ***"}"#);
        let clean = r#"{"table":"t","inserted_rows":0}"#;
        assert_eq!(scrub_details_json(clean, &configs), clean);
        assert_eq!(scrub_details_json("not json Details-Pw-91", &configs), "not json ***");
    }

    /// A connection whose connect fails with a message that echoes its password.
    struct FailingConnect(ConnectionConfig);

    impl ConnectionAccess for FailingConnect {
        fn config(&self, _: &str) -> BoxFuture<'static, Option<ConnectionConfig>> {
            let config = self.0.clone();
            Box::pin(async move { Some(config) })
        }

        fn secret_configs(&self, _: &str) -> BoxFuture<'static, Vec<ConnectionConfig>> {
            let config = self.0.clone();
            Box::pin(async move { vec![config] })
        }

        fn ensure_connected(&self, _: ConnectionConfig) -> BoxFuture<'static, Result<String, String>> {
            Box::pin(async { Err("could not connect to postgres://u:Src-Pw-2113@h/app (password=Src-Pw-2113)".into()) })
        }
    }

    /// Review A m1: `object_source` scrubs its error, as `run_connected`'s siblings do, so the routine
    /// rename's inline error shows no password.
    #[test]
    fn object_source_error_is_scrubbed() {
        let config: ConnectionConfig = serde_json::from_value(serde_json::json!({
            "id": "c1", "name": "n", "db_type": "postgres", "host": "h", "port": 1, "username": "u",
            "password": "Src-Pw-2113",
        }))
        .expect("config");
        let dir = tempfile::tempdir().expect("temp dir");
        let secrets: Arc<Mutex<dyn crate::secrets::SecretStore>> =
            Arc::new(Mutex::new(crate::secrets::MemorySecretStore::default()));
        let services = services::open_with_secrets(crate::app_paths::AppPaths::at(dir.path().join("data")), secrets)
            .expect("services");
        let executor = Executor::with_access(
            services.state.clone(),
            services.storage.clone(),
            Arc::new(FailingConnect(config.clone())),
        );
        let error = services::runtime()
            .expect("runtime")
            .block_on(executor.object_source(
                &config,
                "app",
                "public",
                "f",
                dbx_core::db::ObjectSourceKind::Function,
                None,
                None,
            ))
            .expect_err("the connect fails");
        assert!(!error.contains("Src-Pw-2113"), "{error}");
        assert!(error.starts_with("could not connect to "), "{error}");
    }

    /// P2 polish review M1: a Run whose connect fails shows the connect error scrubbed, even through
    /// a `ConnectionAccess` that does not scrub one layer down (the loader does in production).
    #[test]
    fn run_connect_error_is_scrubbed() {
        let config: ConnectionConfig = serde_json::from_value(serde_json::json!({
            "id": "c1", "name": "n", "db_type": "postgres", "host": "h", "port": 1, "username": "u",
            "password": "Src-Pw-2113",
        }))
        .expect("config");
        let dir = tempfile::tempdir().expect("temp dir");
        let secrets: Arc<Mutex<dyn crate::secrets::SecretStore>> =
            Arc::new(Mutex::new(crate::secrets::MemorySecretStore::default()));
        let services = services::open_with_secrets(crate::app_paths::AppPaths::at(dir.path().join("data")), secrets)
            .expect("services");
        let executor = Executor::with_access(
            services.state.clone(),
            services.storage.clone(),
            Arc::new(FailingConnect(config.clone())),
        );
        let req = ExecuteRequest {
            tab_id: "tab1".into(),
            target: QueryTarget { connection_id: "c1".into(), database: "app".into(), schema: None, catalog: None },
            sql: "select 1".into(),
            source_offset: None,
            page_limit: 100,
            page_offset: 0,
            max_rows: Some(100),
            global_timeout_secs: 60,
            timeout_inherit: false,
            continue_on_error: false,
            txn: TxnMode::Auto,
        };
        let response =
            services::runtime().expect("runtime").block_on(executor.execute(Executor::execution_id(), req, |_| {}));
        let error = format!("{:?}", response.outcome.expect_err("the connect fails"));
        assert!(!error.contains("Src-Pw-2113"), "{error}");
        assert!(error.contains("could not connect to "), "{error}");
    }

    /// P2 polish A2: the toolbar's database and schema lists scrub a connect error too.
    #[test]
    fn database_and_schema_list_connect_errors_are_scrubbed() {
        let config: ConnectionConfig = serde_json::from_value(serde_json::json!({
            "id": "c1", "name": "n", "db_type": "postgres", "host": "h", "port": 1, "username": "u",
            "password": "Src-Pw-2113",
        }))
        .expect("config");
        let dir = tempfile::tempdir().expect("temp dir");
        let secrets: Arc<Mutex<dyn crate::secrets::SecretStore>> =
            Arc::new(Mutex::new(crate::secrets::MemorySecretStore::default()));
        let services = services::open_with_secrets(crate::app_paths::AppPaths::at(dir.path().join("data")), secrets)
            .expect("services");
        let executor = Executor::with_access(
            services.state.clone(),
            services.storage.clone(),
            Arc::new(FailingConnect(config.clone())),
        );
        let runtime = services::runtime().expect("runtime");
        let error = runtime.block_on(executor.list_database_names(&config)).expect_err("the connect fails");
        assert!(!error.contains("Src-Pw-2113"), "{error}");
        assert!(error.starts_with("could not connect to "), "{error}");
        let error = runtime.block_on(executor.list_schema_names(&config, "app")).expect_err("the connect fails");
        assert!(!error.contains("Src-Pw-2113"), "{error}");
    }

    /// Review A (a): the structured code keeps the key and the lower-cased stage, nothing else.
    #[test]
    fn failure_code_reads_key_and_stage() {
        let code = failure_code(&BackendError::from_timeout_detail("Query timed out"));
        assert_eq!(code.message_key, "backendErrors.jdbc.operationTimedOut");
        assert_eq!(code.stage.as_deref(), Some("execute"));
        let plain = failure_code(&BackendError::from_legacy_string("permission denied"));
        assert_ne!(plain.message_key, "backendErrors.jdbc.operationTimedOut");
    }

    /// `dispatch:skipped-cancelled`: Stop before the dispatch wins; after it, the cancel retries
    /// only for an auto-commit run.
    #[test]
    fn a_cancelled_execution_is_not_dispatched() {
        let executions = Executions::default();
        lock_executions(&executions).insert("a".into(), InFlight::default());
        mark_cancelled(&executions, "a");
        assert!(!claim_dispatch(&executions, "a", false), "Stop came first: nothing is sent");
        assert!(!awaits_registration(&executions, "a"));

        lock_executions(&executions).insert("b".into(), InFlight::default());
        assert!(claim_dispatch(&executions, "b", false));
        assert!(awaits_registration(&executions, "b"), "an auto-commit run registers inside execute_multi");
        lock_executions(&executions).insert("c".into(), InFlight::default());
        assert!(claim_dispatch(&executions, "c", true));
        assert!(!awaits_registration(&executions, "c"), "manual runs register no id: no retry");

        // Not registered by `execute` (a direct run): never refused.
        assert!(claim_dispatch(&executions, "unknown", false));
        mark_cancelled(&executions, "unknown");
        assert!(!lock_executions(&executions).contains_key("unknown"), "cancel registers nothing");
    }

    #[test]
    fn an_abandoned_run_does_not_adopt_its_session() {
        let txn = Mutex::new(TxnState::default());
        assert!(adopt_session(&txn, "s1"));
        assert_eq!(txn.lock().unwrap().session.as_deref(), Some("s1"));
        txn.lock().unwrap().abandoned = true;
        assert!(!adopt_session(&txn, "s2"), "nobody waits for s2: the task rolls it back");
        assert_eq!(txn.lock().unwrap().session.as_deref(), Some("s1"));
    }

    #[test]
    fn unsupported_begin_is_recognised() {
        assert!(is_unsupported_manual_transaction_method("Unknown method begin_manual_transaction"));
        assert!(!is_unsupported_manual_transaction_method("connection refused"));
    }

    #[test]
    fn first_page_plan_pages_a_plain_select() {
        let plan = plan_first_page("select * from t", Some(DatabaseType::Sqlite), "sqlite", false, 100, Some(100_000));
        assert_eq!(plan.page_limit, Some(100));
        assert_eq!(plan.display_page_limit, Some(100));
        assert_eq!(plan.page_offset, Some(0));
        assert!(plan.count_sql.is_some());
        assert_eq!(plan.base_sql, "select * from t");
    }

    #[test]
    fn first_page_plan_is_capped_by_max_rows() {
        let plan = plan_first_page("select * from t", Some(DatabaseType::Sqlite), "sqlite", false, 100, Some(40));
        assert_eq!(plan.page_limit, Some(40));
        assert_eq!(plan.display_page_limit, Some(100), "the display limit stays the page size");
    }
}
