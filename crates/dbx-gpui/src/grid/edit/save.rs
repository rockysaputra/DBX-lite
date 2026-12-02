//! Commit / Rollback (or Save / Discard) of the pending changes: the port of `saveChanges`
//! (`composables/useDataGridEditor.ts:1820-2016`, "UE" below), `discardChanges` (`UE:2018-2030`),
//! the toolbar handlers `onToolbarCommit` / `onToolbarRollback` (`DataGrid.vue:4124-4132`, "DG"),
//! the save error banner (`DG:13309`, `components/ui/ErrorBanner.vue` card variant) and the
//! row-status filter (`DG:11541-11553`).
//!
//! # The pipeline (`UE:1820-2016`, in Vue's order)
//!
//! 1. Snapshot the pending changes; nothing pending: [`SaveOutcome::Nothing`].
//! 2. A read-only connection asks to unlock writes ([`guards::ensure_write_access_for_mutation`],
//!    source `readOnlyUnlock.sourceDataEditor`, the SQL is `describeDataGridChanges`).
//! 3. `prepare_data_grid_save_for_driver_profile` on the runtime's blocking pool.
//! 4. A `validation_error` goes to the banner; the changes stay.
//! 5. No statements: the changes stay, nothing is said.
//! 6. The keyless guards (`verifyKeylessGuards`, `UE:1563-1585`): each count must be a finite
//!    number not above `max_matched_rows`; a non-number refuses with
//!    [`KEYLESS_GUARD_UNVERIFIED_ERROR`].
//! 7. Production: `assess_production_sql(statements.join(";\n"))`; an active production mutation
//!    always asks (the P2.4 production dialog, the SQL shown is `statements.join("\n")`).
//! 8. Execute ([`exec_path`]): the tab's manual transaction, else one transaction when
//!    `use_transaction && statements > 1`, else statement by statement.
//! 9. History (`recordDataGridHistory` / `recordFailedDataGridHistory`).
//! 10. Success: the changes are cleared and the page on screen reloads (R4). Failure: the banner,
//!     the changes stay (`finishInterruptedSaveChanges`).
//!
//! There is no generic confirmation before a commit (`DG:4124`).
//!
//! The pipeline itself ([`run_pipeline`]) talks to the outside world only through [`SavePorts`],
//! so its order is tested with fakes; [`save_changes`] runs it with the real ports. Every backend
//! call runs on `services::runtime()` (the executor's methods and [`prepare_on_runtime`]); the
//! dialogs run on the foreground through the P2.4 modal queue. Nothing holds a lock across an await.
//!
//! Stale answers: the save remembers the result it was started on. If the grid is gone or shows
//! other rows when the answer arrives (a new load, a closed tab), the answer is dropped.

use crate::workspace::metrics::{ds, ds_px_cx};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Arc, Weak};
use std::time::Instant;

use dbx_core::data_grid_sql::{DataGridSavePreparation, DataGridSaveStatementOptions};
use dbx_core::history::HistoryEntry;
use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use futures::future::LocalBoxFuture;
use futures::FutureExt as _;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    anchored, deferred, div, point, prelude::*, Anchor, AnyElement, App, AsyncApp, Bounds, ClipboardItem, Context,
    FontWeight, KeyDownEvent, MouseDownEvent, Pixels, SharedString, Task, WeakEntity,
};
use serde::Serialize;
use serde_json::Value;

use super::pending::{row_status_filter_after_adding_row, RowStatusFilter};
use super::save_options::{build_save_options, save_action_mode, save_toolbar_state, SaveActionMode};
use super::state::EditTarget;
use crate::grid::compact::CompactResult;
use crate::grid::data_grid::{DataGrid, GridContext};
use crate::i18n::t;
use crate::icons::IconName;
use crate::query::executor::{iso_timestamp_ms, Executor, QueryTarget};
use crate::query::guards::{self, GuardRequest};
use crate::query::result_pane::{bounds_probe, icon, COPIED_TOAST_MS};
use crate::query::rules;
use crate::query::safety::{assess_production_sql, ProductionAssessment};
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::title_bar::Toast;

/// `KEYLESS_GUARD_UNVERIFIED_ERROR` (`UE:24`), copied verbatim: Vue shows it untranslated.
pub const KEYLESS_GUARD_UNVERIFIED_ERROR: &str = "Cannot safely update or delete this row: the table has no primary key, and DBX could not check on the server whether the row can be targeted uniquely. Add a primary key or unique index before editing.";

/// `normalizeDataGridSaveError`'s Hive text (`lib/dataGrid/dataGridSql.ts:170-176`).
const HIVE_UPDATE_DELETE_ERROR: &str = "Hive UPDATE/DELETE are not enabled for this table or server. Add rows with INSERT, or enable ACID transactional tables in Hive before editing/deleting existing rows.";

// ---------------------------------------------------------------- pure rules

/// One step of the pipeline, in the order Vue runs them (the tests record them).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveStep {
    ReadOnlyUnlock,
    Prepare,
    Validate,
    KeylessGuards,
    Production,
    Execute,
    History,
    Reload,
}

/// How the statements are sent (`UE:1949-1987`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExecPath {
    /// `executeInManualTransaction(txnSessionId, statements.join(";\n"))`.
    ManualTransaction(String),
    /// `executeInTransaction`: all or nothing.
    Transaction,
    /// `executeBatch`: one by one, earlier successes stay.
    OneByOne,
}

/// The branch of `UE:1949-1987` for a backend save target.
pub fn exec_path(manual_txn: Option<&str>, use_transaction: bool, statements: usize) -> ExecPath {
    match manual_txn.filter(|session| !session.is_empty()) {
        Some(session) => ExecPath::ManualTransaction(session.to_owned()),
        None if use_transaction && statements > 1 => ExecPath::Transaction,
        None => ExecPath::OneByOne,
    }
}

/// What a save ended with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveOutcome {
    /// Written; the changes are cleared and the page reloads.
    Saved { affected: Option<i64> },
    /// Stopped with the changes kept; `Some` is the banner text (`saveError`).
    Interrupted(Option<String>),
    /// The user declined a confirmation (read-only unlock, production); the changes stay.
    Cancelled,
    /// Nothing pending, a save already running, or no grid.
    Nothing,
}

/// `normalizeDataGridSaveError` (`dataGridSql.ts:170-176`): Hive / Argo's "not transactional" error
/// becomes an explanation, anything else stays as it is.
pub fn normalize_save_error(db: Option<DatabaseType>, message: &str) -> String {
    let hive = matches!(db, Some(DatabaseType::Hive)) || db.map(|db| db.as_str()) == Some("argo");
    let lower = message.to_lowercase();
    if hive && (lower.contains("attempt to do update or delete") || lower.contains("error 10294")) {
        return HIVE_UPDATE_DELETE_ERROR.to_owned();
    }
    message.to_owned()
}

/// How many rows each kind of change touches (`PendingSaveSnapshot` sizes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChangeCounts {
    pub inserted: usize,
    pub updated: usize,
    pub deleted: usize,
}

impl ChangeCounts {
    pub fn is_empty(&self) -> bool {
        self.inserted + self.updated + self.deleted == 0
    }

    /// `describeDataGridChanges` (`UE:2241-2244`): the text the read-only unlock dialog shows.
    pub fn describe(&self) -> String {
        let parts: Vec<String> = [(self.inserted, "INSERT"), (self.updated, "UPDATE"), (self.deleted, "DELETE")]
            .into_iter()
            .filter(|(count, _)| *count > 0)
            .map(|(count, kind)| format!("{kind}: {count} row(s)"))
            .collect();
        if parts.is_empty() {
            "DATA GRID WRITE".to_owned()
        } else {
            parts.join("\n")
        }
    }

    /// `dataChangeOperation` (`UE:1655-1658`).
    pub fn operation(&self) -> &'static str {
        let kinds: Vec<&'static str> = [(self.inserted, "INSERT"), (self.updated, "UPDATE"), (self.deleted, "DELETE")]
            .into_iter()
            .filter(|(count, _)| *count > 0)
            .map(|(_, kind)| kind)
            .collect();
        match kinds.as_slice() {
            [only] => only,
            _ => "DATA CHANGE",
        }
    }
}

/// `details` of `recordDataGridHistory` (`UE:1605-1614`), in Vue's key order; `undefined` keys
/// are left out as `JSON.stringify` does.
#[derive(Serialize)]
struct HistoryDetails<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    schema: Option<&'a str>,
    table: &'a str,
    inserted_rows: usize,
    updated_rows: usize,
    deleted_rows: usize,
    statement_count: usize,
    rollback_statement_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a str>,
}

/// Where the history row points.
#[derive(Clone, Debug, Default)]
pub struct HistoryTarget {
    pub connection_id: String,
    pub connection_name: String,
    pub database: String,
    /// `tableMeta.schema`.
    pub schema: Option<String>,
    pub table: String,
}

impl HistoryTarget {
    /// `tableHistoryTarget` (`UE:1649-1653`): `schema.table`, empty parts left out.
    pub fn label(&self) -> String {
        [self.schema.as_deref().unwrap_or(""), self.table.as_str()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(".")
    }
}

/// The `historyStore.add` entry of `recordDataGridHistory` (`UE:1601-1630`). `outcome` is the
/// affected rows on success (`None`: the statement count stands in), the normalised error on
/// failure. The row holds the SQL and the target, never a secret (the executor scrubs `error`).
pub fn data_change_history_entry(
    target: &HistoryTarget,
    statements: &[String],
    rollback: &[String],
    elapsed_ms: u128,
    counts: ChangeCounts,
    outcome: Result<Option<i64>, &str>,
) -> HistoryEntry {
    let success = outcome.is_ok();
    let error = outcome.err();
    let details = HistoryDetails {
        schema: target.schema.as_deref(),
        table: &target.table,
        inserted_rows: counts.inserted,
        updated_rows: counts.updated,
        deleted_rows: counts.deleted,
        statement_count: statements.len(),
        rollback_statement_count: if success { rollback.len() } else { 0 },
        error,
    };
    HistoryEntry {
        id: uuid::Uuid::new_v4().to_string(),
        connection_id: target.connection_id.clone(),
        connection_name: target.connection_name.clone(),
        database: target.database.clone(),
        sql: statements.join("\n"),
        executed_at: iso_timestamp_ms(std::time::SystemTime::now()),
        execution_time_ms: elapsed_ms,
        success,
        error: error.map(str::to_owned),
        activity_kind: "data_change".to_owned(),
        operation: counts.operation().to_owned(),
        target: target.label(),
        affected_rows: match outcome {
            Ok(affected) => Some(affected.unwrap_or(statements.len() as i64)),
            Err(_) => None,
        },
        rollback_sql: (success && !rollback.is_empty()).then(|| rollback.join("\n")),
        details_json: serde_json::to_string(&details).ok(),
    }
}

/// `Number(matched)` of a keyless guard, when finite.
fn guard_count(value: Option<&Value>) -> Option<f64> {
    rules::js_number(value?).filter(|count| count.is_finite())
}

// ---------------------------------------------------------------- the pipeline

/// Everything the pipeline needs, owned.
pub struct SaveInput {
    pub options: DataGridSaveStatementOptions,
    pub driver_profile: Option<String>,
    pub db_type: Option<DatabaseType>,
    pub config: Option<ConnectionConfig>,
    /// `database.value` (the production dialog, `UE:1934`).
    pub database: String,
    /// `manualTransactionSessionId` (`tab.txnSessionId`).
    pub manual_txn: Option<String>,
    pub use_transaction: bool,
    /// `hasBackendSaveTarget` (`UE:374`): a connection and a table.
    pub has_backend_target: bool,
    pub counts: ChangeCounts,
    pub history: HistoryTarget,
}

/// The world the pipeline talks to. Each call is one step; the futures are foreground futures
/// (the real ones hand their backend work to the runtime).
pub trait SavePorts {
    /// `ensureReadOnlyWriteAccess({ treatAsMutation: true })`: true to go on.
    fn unlock_read_only(&mut self, config: &ConnectionConfig, describe: String) -> LocalBoxFuture<'static, bool>;
    /// `isSaving = true` and `saveError = ""` (`UE:1857-1858`).
    fn saving_started(&mut self) {}
    fn prepare(
        &mut self,
        options: DataGridSaveStatementOptions,
        driver_profile: Option<String>,
    ) -> LocalBoxFuture<'static, Result<DataGridSavePreparation, String>>;
    /// The first cell of a keyless guard's count.
    fn guard_count(
        &mut self,
        sql: String,
        schema: Option<String>,
        manual_txn: Option<String>,
    ) -> LocalBoxFuture<'static, Result<Option<Value>, String>>;
    /// The production dialog: true when confirmed.
    fn confirm_production(&mut self, sql: String, assessment: ProductionAssessment) -> LocalBoxFuture<'static, bool>;
    fn execute(
        &mut self,
        path: ExecPath,
        statements: Vec<String>,
        schema: Option<String>,
    ) -> LocalBoxFuture<'static, Result<i64, String>>;
    fn record_history(&mut self, entry: HistoryEntry) -> LocalBoxFuture<'static, ()>;
    /// Secrets out of a text the banner will show.
    fn scrub(&mut self, text: String) -> LocalBoxFuture<'static, String>;
}

/// What [`run_pipeline`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PipelineReport {
    pub outcome: SaveOutcome,
    pub steps: Vec<SaveStep>,
}

/// `saveChanges` (`UE:1820-2016`) from the snapshot on, without the grid: see the module docs.
/// [`SaveStep::Reload`] is the caller's (it needs the grid).
pub async fn run_pipeline(input: SaveInput, ports: &mut dyn SavePorts) -> PipelineReport {
    let mut steps = Vec::new();
    let outcome = pipeline(input, ports, &mut steps).await;
    PipelineReport { outcome, steps }
}

async fn pipeline(input: SaveInput, ports: &mut dyn SavePorts, steps: &mut Vec<SaveStep>) -> SaveOutcome {
    if input.counts.is_empty() {
        return SaveOutcome::Nothing;
    }
    // `UE:1824-1829`.
    if let Some(config) = input.config.as_ref().filter(|config| config.read_only) {
        steps.push(SaveStep::ReadOnlyUnlock);
        if !ports.unlock_read_only(config, input.counts.describe()).await {
            return SaveOutcome::Cancelled;
        }
    }
    ports.saving_started();

    // `UE:1889-1905`.
    steps.push(SaveStep::Prepare);
    let prepared = match ports.prepare(input.options, input.driver_profile).await {
        Ok(prepared) => prepared,
        Err(error) => {
            let text = normalize_save_error(input.db_type, &error);
            return SaveOutcome::Interrupted(Some(ports.scrub(text).await));
        }
    };
    steps.push(SaveStep::Validate);
    if let Some(error) = prepared.validation_error {
        return SaveOutcome::Interrupted(Some(error));
    }
    let statements = prepared.statements;
    if statements.is_empty() {
        return SaveOutcome::Interrupted(None);
    }
    let rollback = prepared.rollback_statements;
    let schema = prepared.execution_schema;

    // `verifyKeylessGuards` (`UE:1563-1585`, `:1912-1921`).
    if !prepared.keyless_guards.is_empty() {
        steps.push(SaveStep::KeylessGuards);
        if !input.has_backend_target {
            return SaveOutcome::Interrupted(Some(KEYLESS_GUARD_UNVERIFIED_ERROR.to_owned()));
        }
        for guard in prepared.keyless_guards {
            match ports.guard_count(guard.sql, schema.clone(), input.manual_txn.clone()).await {
                Ok(matched) => match guard_count(matched.as_ref()) {
                    None => return SaveOutcome::Interrupted(Some(KEYLESS_GUARD_UNVERIFIED_ERROR.to_owned())),
                    Some(count) if count > f64::from(guard.max_matched_rows) => {
                        return SaveOutcome::Interrupted(Some(guard.message))
                    }
                    Some(_) => {}
                },
                Err(error) => {
                    let text = normalize_save_error(input.db_type, &error);
                    return SaveOutcome::Interrupted(Some(ports.scrub(text).await));
                }
            }
        }
    }

    // `UE:1922-1940`: always asked for an active production mutation.
    let assessment = assess_production_sql(&statements.join(";\n"), input.config.as_ref(), Some(&input.database));
    if assessment.active && assessment.is_mutation {
        steps.push(SaveStep::Production);
        if !ports.confirm_production(statements.join("\n"), assessment).await {
            return SaveOutcome::Cancelled;
        }
    }

    // `UE:1949-1987`. Without a backend target Vue has only the `onExecuteSql` fallback, which
    // the GPUI grid does not have: nothing is sent.
    if !input.has_backend_target {
        return SaveOutcome::Interrupted(None);
    }
    steps.push(SaveStep::Execute);
    let path = exec_path(input.manual_txn.as_deref(), input.use_transaction, statements.len());
    let started = Instant::now();
    let executed = ports.execute(path, statements.clone(), schema).await;
    let elapsed = started.elapsed().as_millis();

    steps.push(SaveStep::History);
    match executed {
        Ok(affected) => {
            let entry = data_change_history_entry(
                &input.history,
                &statements,
                &rollback,
                elapsed,
                input.counts,
                Ok(Some(affected)),
            );
            ports.record_history(entry).await;
            SaveOutcome::Saved { affected: Some(affected) }
        }
        Err(error) => {
            // `recordFailedDataGridHistory` (`UE:1632-1643`). The text is scrubbed once, before
            // anything keeps it: the history row stores it twice (`error` and
            // `details_json.error`) and the banner shows it.
            let message = ports.scrub(normalize_save_error(input.db_type, &error)).await;
            let entry =
                data_change_history_entry(&input.history, &statements, &rollback, elapsed, input.counts, Err(&message));
            ports.record_history(entry).await;
            SaveOutcome::Interrupted(Some(message))
        }
    }
}

/// `api.prepareDataGridSave` (`prepare_data_grid_save`, `src-tauri/src/commands/query.rs:698`) on
/// the runtime's blocking pool: it is CPU-bound and must not run on the UI thread.
pub async fn prepare_on_runtime(
    options: DataGridSaveStatementOptions,
    driver_profile: Option<String>,
) -> Result<DataGridSavePreparation, String> {
    let runtime = crate::services::runtime()?;
    runtime
        .spawn_blocking(move || {
            dbx_core::data_grid_sql::prepare_data_grid_save_for_driver_profile(options, driver_profile.as_deref())
        })
        .await
        .map_err(|error| format!("The save preparation stopped unexpectedly: {error}"))
}

// ---------------------------------------------------------------- the real ports

struct LivePorts {
    executor: Executor,
    target: QueryTarget,
    data_tab: bool,
    config: Option<ConnectionConfig>,
    database: String,
    /// `readOnlyUnlock.sourceDataEditor`, translated.
    source: String,
    grid: WeakEntity<DataGrid>,
    result: Weak<CompactResult>,
    cx: AsyncApp,
}

impl SavePorts for LivePorts {
    fn unlock_read_only(&mut self, config: &ConnectionConfig, describe: String) -> LocalBoxFuture<'static, bool> {
        let (config, source, mut cx) = (config.clone(), self.source.clone(), self.cx.clone());
        async move { guards::ensure_write_access_for_mutation(&config, describe, &source, &mut cx).await }.boxed_local()
    }

    fn saving_started(&mut self) {
        let result = self.result.clone();
        let _ = self.grid.update(&mut self.cx, |grid, cx| {
            if grid.shows(&result) {
                grid.save.saving = true;
                grid.set_save_error_message(None, cx);
                cx.notify();
            }
        });
    }

    fn prepare(
        &mut self,
        options: DataGridSaveStatementOptions,
        driver_profile: Option<String>,
    ) -> LocalBoxFuture<'static, Result<DataGridSavePreparation, String>> {
        prepare_on_runtime(options, driver_profile).boxed_local()
    }

    fn guard_count(
        &mut self,
        sql: String,
        schema: Option<String>,
        manual_txn: Option<String>,
    ) -> LocalBoxFuture<'static, Result<Option<Value>, String>> {
        let (executor, target, data_tab) = (self.executor.clone(), self.target.clone(), self.data_tab);
        async move { executor.grid_save_guard_count(&target, data_tab, &sql, schema, manual_txn.as_deref()).await }
            .boxed_local()
    }

    fn confirm_production(&mut self, sql: String, assessment: ProductionAssessment) -> LocalBoxFuture<'static, bool> {
        let request = GuardRequest { sql, config: self.config.clone(), database: self.database.clone() };
        let (source, mut cx) = (self.source.clone(), self.cx.clone());
        async move { guards::confirm_production_write(request, &assessment, &source, &mut cx).await }.boxed_local()
    }

    fn execute(
        &mut self,
        path: ExecPath,
        statements: Vec<String>,
        schema: Option<String>,
    ) -> LocalBoxFuture<'static, Result<i64, String>> {
        let (executor, target, data_tab) = (self.executor.clone(), self.target.clone(), self.data_tab);
        async move { executor.execute_grid_save(&target, data_tab, statements, schema, path).await }.boxed_local()
    }

    fn record_history(&mut self, entry: HistoryEntry) -> LocalBoxFuture<'static, ()> {
        let executor = self.executor.clone();
        let cx = self.cx.clone();
        async move {
            let (id, name, database) =
                (entry.connection_id.clone(), entry.connection_name.clone(), entry.database.clone());
            executor.save_history(entry).await;
            // `historyStore.add`: an open History panel reloads.
            cx.update(|cx| crate::panels::history::notify_saved_for(&id, &name, &database, cx));
        }
        .boxed_local()
    }

    fn scrub(&mut self, text: String) -> LocalBoxFuture<'static, String> {
        let (executor, id) = (self.executor.clone(), self.target.connection_id.clone());
        async move { executor.scrub_error(&id, text).await }.boxed_local()
    }
}

/// What the owner hands the grid so it can save: the executor and the tab's open manual
/// transaction (`:manual-transaction-session-id="activeTab.txnSessionId"`, `CA:1909`; a data tab
/// has none, `CA:2330-2362`).
#[derive(Clone)]
pub struct SaveBinding {
    pub executor: Executor,
    /// Read when a save starts.
    pub manual_txn: Option<Rc<dyn Fn(&App) -> Option<String>>>,
}

impl SaveBinding {
    pub fn new(executor: Executor) -> Self {
        Self { executor, manual_txn: None }
    }
}

/// `saveChanges` for `grid` (see the module docs), from the `snapshot` the grid took with
/// `begin_save` and whether it is a data tab. The grid is already being updated when a save starts
/// (`commit_changes` runs inside it), so nothing here may update it before the first await. The
/// task resolves after the grid took the
/// answer (or dropped it as stale); callers usually `.detach()` it.
fn save_changes(
    grid: WeakEntity<DataGrid>,
    target: EditTarget,
    executor: Executor,
    manual_txn: Option<String>,
    snapshot: SaveSnapshot,
    data_tab: bool,
    cx: &mut App,
) -> Task<SaveOutcome> {
    let source = t(cx, "readOnlyUnlock.sourceDataEditor").to_string();
    cx.spawn(async move |cx| {
        let config = executor.connection_config(&target.connection_id).await;
        let history = HistoryTarget {
            connection_id: target.connection_id.clone(),
            connection_name: config.as_ref().map(|config| config.name.clone()).unwrap_or_default(),
            database: target.database.clone(),
            schema: target.table_meta.schema.clone(),
            table: target.table_meta.table_name.clone(),
        };
        let input = SaveInput {
            options: snapshot.options,
            driver_profile: target.driver_profile.clone(),
            db_type: target.db_type,
            config: config.clone(),
            database: target.database.clone(),
            manual_txn,
            use_transaction: target.use_transaction,
            has_backend_target: !target.connection_id.is_empty(),
            counts: snapshot.counts,
            history,
        };
        let mut ports = LivePorts {
            executor,
            target: QueryTarget {
                connection_id: target.connection_id.clone(),
                database: target.database.clone(),
                schema: target.schema.clone(),
                catalog: target.catalog.clone(),
            },
            data_tab,
            config,
            database: target.database.clone(),
            source,
            grid: grid.clone(),
            result: snapshot.result.clone(),
            cx: cx.clone(),
        };
        let report = run_pipeline(input, &mut ports).await;
        let outcome = report.outcome;
        let applied = outcome.clone();
        let _ = grid.update(cx, |grid, cx| grid.finish_save(&snapshot.result, applied, cx));
        outcome
    })
}

/// What a save starts from.
struct SaveSnapshot {
    options: DataGridSaveStatementOptions,
    counts: ChangeCounts,
    /// The rows the changes belong to: a different result means the answer is stale.
    result: Weak<CompactResult>,
}

// ---------------------------------------------------------------- grid state

/// The grid's save state (`isSaving`, `saveError`, `rowStatusFilter`, the SQL preview panel).
#[derive(Default)]
pub struct SaveState {
    /// A save is between its first and last step (dialogs included): a second one is ignored.
    pub(crate) running: bool,
    /// `isSaving`: set once the read-only unlock passed (`UE:1857`).
    pub(crate) saving: bool,
    /// `saveError`.
    pub(crate) error: Option<String>,
    /// `rowStatusFilter`.
    pub(crate) status_filter: RowStatusFilter,
    pub(crate) status_menu_open: bool,
    pub(crate) status_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub(crate) binding: Option<SaveBinding>,
    pub(crate) preview: super::sql_preview::PreviewState,
}

impl DataGrid {
    /// The executor (and the manual transaction) a save runs with; without it Save does nothing.
    pub fn set_save_binding(&mut self, binding: Option<SaveBinding>) {
        self.save.binding = binding;
    }

    /// `isSaving`.
    pub fn is_saving(&self) -> bool {
        self.save.saving
    }

    /// `saveError`.
    pub fn save_error(&self) -> Option<&str> {
        self.save.error.as_deref()
    }

    /// Shows (or clears) the save banner; the dirty cells take the error fills while it shows
    /// (`.data-grid--has-save-error`).
    pub fn set_save_error_message(&mut self, message: Option<String>, cx: &mut Context<Self>) {
        let on = message.is_some();
        self.save.error = message;
        self.set_save_error(on, cx);
        cx.notify();
    }

    /// `transactionActive` (`UE:368`): Commit mode with changes pending. Vue raises it on the
    /// first edit and keeps it in the undo snapshots, which makes it follow the changes; a raised
    /// flag with nothing pending only makes Refresh discard nothing.
    pub fn transaction_active(&self) -> bool {
        self.edit.target().is_some_and(|target| target.use_transaction) && !self.pending().is_empty()
    }

    /// `saveActionMode` (`DG:3760`).
    pub fn save_action_mode(&self) -> SaveActionMode {
        save_action_mode(self.edit.target().is_some_and(|target| target.use_transaction))
    }

    /// `saveToolbarState` (`DG:3767`): (show the Preview / Save / Rollback group, disabled).
    pub fn save_toolbar_state(&self) -> (bool, bool) {
        save_toolbar_state(self.editable(), self.edit.target().is_some(), !self.pending().is_empty(), self.save.saving)
    }

    /// Whether the grid still shows `result` (the rows a save or preview started on).
    pub(crate) fn shows(&self, result: &Weak<CompactResult>) -> bool {
        result.upgrade().is_some_and(|result| Arc::ptr_eq(&result, self.result()))
    }

    /// `snapshotPendingSaveChanges` + `saveStatementOptions` (`UE:1524-1537`); `None` when nothing
    /// is pending or a save is running.
    fn begin_save(&mut self, target: &EditTarget) -> Option<SaveSnapshot> {
        if self.save.running {
            return None;
        }
        let (options, counts) = {
            let pending = self.pending();
            if pending.is_empty() {
                return None;
            }
            let counts = ChangeCounts {
                inserted: pending.new_rows().len(),
                updated: pending.dirty_row_count(),
                deleted: pending.deleted().len(),
            };
            let options = build_save_options(
                &target.table_meta,
                target.db_type,
                target.identifier_quote.as_deref(),
                self.result(),
                target.source_columns.as_deref(),
                &pending,
            );
            (options, counts)
        };
        self.save.running = true;
        Some(SaveSnapshot { options, counts, result: Arc::downgrade(self.result()) })
    }

    /// The tail of `saveChanges`: `finishSaveChanges` / `finishInterruptedSaveChanges`, and on
    /// success `clearSavedPendingChanges` + `exitTransaction` + `reloadCurrentData` (R4). A stale
    /// answer only ends the saving state.
    pub(crate) fn finish_save(&mut self, result: &Weak<CompactResult>, outcome: SaveOutcome, cx: &mut Context<Self>) {
        self.save.running = false;
        self.save.saving = false;
        if !self.shows(result) {
            cx.notify();
            return;
        }
        match outcome {
            SaveOutcome::Saved { .. } => {
                // The reload replaces the rows, which drops every pending change anyway; edits made
                // while the save ran go with them, as in Vue.
                self.update_pending(cx, |pending| pending.discard());
                self.reload_current_page(cx);
            }
            SaveOutcome::Interrupted(Some(message)) => self.set_save_error_message(Some(message), cx),
            SaveOutcome::Interrupted(None) | SaveOutcome::Cancelled | SaveOutcome::Nothing => {}
        }
        cx.notify();
    }

    /// `onToolbarCommit` (`DG:4124-4126`): no confirmation of its own.
    pub fn commit_changes(&mut self, cx: &mut Context<Self>) -> Task<SaveOutcome> {
        let (Some(binding), Some(target)) = (self.save.binding.clone(), self.edit.target().cloned()) else {
            return Task::ready(SaveOutcome::Nothing);
        };
        let (show, disabled) = self.save_toolbar_state();
        if !show || disabled {
            return Task::ready(SaveOutcome::Nothing);
        }
        if self.edit.editing.is_some() {
            // The press outside the editor commits it first (`prepareDataCellMouseDown`).
            self.commit_edit(cx);
        }
        // A custom target (a document collection) goes to its handler, not to `prepare` (P5.5).
        if let Some(custom) = target.custom.clone() {
            let Some(snapshot) = self.begin_custom_save() else { return Task::ready(SaveOutcome::Nothing) };
            return super::custom_save::save_custom(
                cx.weak_entity(),
                target,
                custom.handler,
                binding.executor,
                snapshot,
                cx,
            );
        }
        let manual_txn = binding.manual_txn.as_ref().and_then(|read| read(cx));
        // The snapshot is taken here: `save_changes` cannot update the grid that is being updated.
        let Some(snapshot) = self.begin_save(&target) else { return Task::ready(SaveOutcome::Nothing) };
        let data_tab = self.context() == GridContext::TableData;
        save_changes(cx.weak_entity(), target, binding.executor, manual_txn, snapshot, data_tab, cx)
    }

    /// `saveGridChangesFromShortcut` (`DG:8741-8749`): true when a save started.
    pub fn save_from_shortcut(&mut self, cx: &mut Context<Self>) -> bool {
        let (show, disabled) = self.save_toolbar_state();
        if !show || disabled || self.save.binding.is_none() {
            return false;
        }
        self.commit_changes(cx).detach();
        true
    }

    /// `discardChanges` (`UE:2018-2030`): the open editor and every pending change go.
    pub fn discard_changes(&mut self, cx: &mut Context<Self>) {
        if self.edit.editing.is_some() {
            self.cancel_edit(cx);
        }
        self.update_pending(cx, |pending| pending.discard());
    }

    /// `onToolbarRollback` (`DG:4128-4132`): discard, then the page on screen again.
    pub fn rollback_changes(&mut self, cx: &mut Context<Self>) {
        self.discard_changes(cx);
        self.reload_current_page(cx);
    }

    /// The toolbar's secondary action: Rollback with a transaction, else Discard (`DG:4304-4309`).
    pub fn secondary_save_action(&mut self, cx: &mut Context<Self>) {
        let (show, disabled) = self.save_toolbar_state();
        if !show || disabled {
            return;
        }
        if self.save_action_mode() == SaveActionMode::Commit {
            self.rollback_changes(cx);
        } else {
            self.discard_changes(cx);
        }
    }

    // ---- row-status filter (`DG:1840`, `:7283`, `:11541-11553`) ----

    /// `rowStatusFilter`.
    pub fn row_status_filter(&self) -> RowStatusFilter {
        self.save.status_filter
    }

    /// `setRowStatusFilter`: the shown rows follow at once.
    pub fn set_row_status_filter(&mut self, filter: RowStatusFilter, cx: &mut Context<Self>) {
        self.save.status_menu_open = false;
        if self.save.status_filter == filter {
            cx.notify();
            return;
        }
        // Vue's `selectedRowIds` survive the filter (`useDataGridSelection.ts:73`): the selection
        // follows its rows (B6).
        self.follow_selected_rows(cx, |grid, cx| {
            grid.save.status_filter = filter;
            let rows_before = grid.display_rows();
            grid.push_data(cx);
            if grid.display_rows() != rows_before {
                grid.rerun_search(cx);
            }
        });
        cx.notify();
    }

    /// `rowStatusFilterAfterAddingRow`: the add / clone / insert-multiple actions (Task 7) call
    /// this after adding rows, so a filter that would hide them goes back to All.
    pub fn note_rows_added(&mut self, cx: &mut Context<Self>) {
        let next = row_status_filter_after_adding_row(self.save.status_filter);
        if next != self.save.status_filter {
            self.set_row_status_filter(next, cx);
        }
    }

    /// `v-if="useTransaction && editable && hasDataGridSaveTarget"` (`DG:11541`).
    pub fn shows_status_filter(&self) -> bool {
        self.editable() && self.edit.target().is_some_and(|target| target.use_transaction)
    }

    /// The status-filter `Select` (`DG:11541-11553`): `px-2 py-0.5 border-r` around an `h-5
    /// max-w-28 text-xs font-medium text-foreground/70` trigger; the menu is a `popper` list.
    pub(crate) fn render_status_filter(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.shows_status_filter() {
            return None;
        }
        let label = t(cx, status_filter_key(self.save.status_filter));
        let open = self.save.status_menu_open;
        let foreground = theme.foreground;
        let trigger = h_flex()
            .id("grid-status-filter")
            .debug_selector(|| "grid-status-filter".into())
            .relative()
            .h(ds(20.))
            .max_w(ds(112.))
            .gap(ds(6.))
            .items_center()
            .text_size(ds(12.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if open { foreground } else { with_opacity(foreground, 0.7) })
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                this.save.status_menu_open = !this.save.status_menu_open;
                cx.notify();
            }))
            .child(bounds_probe(&self.save.status_bounds))
            .child(div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(label))
            .child(icon(IconName::ChevronDown, 12., with_opacity(theme.muted_foreground, 0.5)));
        Some(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .px_2()
                .py(ds(2.))
                .border_r_1()
                .border_color(theme.border)
                .child(trigger)
                .into_any_element(),
        )
    }

    /// The open status-filter list (`SelectContent position="popper"`).
    pub(crate) fn render_status_menu(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.save.status_menu_open || !self.shows_status_filter() {
            return None;
        }
        let anchor = self.save.status_bounds.get();
        let trigger = self.save.status_bounds.clone();
        let current = self.save.status_filter;
        let rows = STATUS_FILTERS.into_iter().map(|filter| {
            let selector = format!("grid-status-filter-{}", status_filter_value(filter));
            h_flex()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .relative()
                .w_full()
                .py(ds(6.))
                .pl_2()
                .pr(ds(32.))
                .items_center()
                .rounded(ds(4.))
                .text_size(ds(14.))
                .line_height(ds(20.))
                .cursor_pointer()
                .hover(|style| style.bg(theme.accent).text_color(theme.accent_foreground))
                .on_click(cx.listener(move |this, _, _, cx| this.set_row_status_filter(filter, cx)))
                .child(t(cx, status_filter_key(filter)))
                .children((filter == current).then(|| {
                    div().absolute().right(ds(8.)).size(ds(14.)).flex().items_center().justify_center().child(icon(
                        IconName::Check,
                        14.,
                        theme.popover_foreground,
                    ))
                }))
        });
        Some(
            deferred(
                anchored()
                    .position(point(anchor.left(), anchor.bottom() + ds_px_cx(4., cx)))
                    .anchor(Anchor::TopLeft)
                    .snap_to_window_with_margin(ds_px_cx(8., cx))
                    .child(
                        crate::grid::toolbar::popover_surface(theme)
                            .id("grid-status-filter-menu")
                            .debug_selector(|| "grid-status-filter-menu".into())
                            .min_w(ds(128.))
                            .p_1()
                            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                                if event.keystroke.key == "escape" {
                                    this.save.status_menu_open = false;
                                    cx.notify();
                                }
                                cx.stop_propagation();
                            }))
                            .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                if !trigger.get().contains(&event.position) {
                                    this.save.status_menu_open = false;
                                    cx.notify();
                                }
                            }))
                            .child(v_flex().children(rows)),
                    ),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    // ---- the save error banner (`DG:13309`, `ErrorBanner.vue` card) ----

    /// `ErrorBanner variant="card" :title="grid.saveErrorTitle" copy-mode="label" dismissible`:
    /// `mx-3 my-2 rounded-lg border border-destructive/30 bg-destructive/10 px-3 py-2`.
    pub(crate) fn render_save_error(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let message = self.save.error.clone()?;
        let destructive = theme.destructive;
        let copy_text = message.clone();
        let copy = h_flex()
            .id("grid-save-error-copy")
            .debug_selector(|| "grid-save-error-copy".into())
            .h(ds(24.))
            .gap_1()
            .px(ds(6.))
            .items_center()
            .rounded(ds(6.))
            .text_size(ds(11.))
            .text_color(with_opacity(destructive, 0.8))
            .cursor_pointer()
            .hover(move |style| style.bg(with_opacity(destructive, 0.15)).text_color(destructive))
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                Toast::show(t(cx, "grid.copied"), std::time::Duration::from_millis(COPIED_TOAST_MS), cx);
            }))
            .child(icon(IconName::Copy, 12., with_opacity(destructive, 0.8)))
            .child(t(cx, "grid.copy"));
        let dismiss = div()
            .id("grid-save-error-dismiss")
            .debug_selector(|| "grid-save-error-dismiss".into())
            .size(ds(24.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(ds(6.))
            .cursor_pointer()
            .hover(move |style| style.bg(with_opacity(destructive, 0.15)))
            .on_click(cx.listener(|this, _, _, cx| this.set_save_error_message(None, cx)))
            .child(icon(IconName::X, 14., with_opacity(destructive, 0.7)));
        Some(
            v_flex()
                .id("grid-save-error")
                .debug_selector(|| "grid-save-error".into())
                .flex_shrink_0()
                .mx_3()
                .my_2()
                .px_3()
                .py_2()
                .gap(ds(6.))
                .rounded(ds(8.))
                .border_1()
                .border_color(with_opacity(destructive, 0.3))
                .bg(with_opacity(destructive, 0.1))
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            h_flex()
                                .items_center()
                                .gap(ds(6.))
                                .text_size(ds(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(destructive)
                                .child(icon(IconName::TriangleAlert, 14., destructive))
                                .child(t(cx, "grid.saveErrorTitle")),
                        )
                        .child(h_flex().flex_shrink_0().items_center().gap(ds(2.)).child(copy).child(dismiss)),
                )
                .child(
                    div()
                        .id("grid-save-error-message")
                        .debug_selector(|| "grid-save-error-message".into())
                        .max_h(ds(160.))
                        .overflow_y_scroll()
                        .text_size(ds(12.))
                        .line_height(ds(19.5))
                        .font_family("Menlo")
                        .text_color(destructive)
                        .child(message),
                )
                .into_any_element(),
        )
    }
}

/// `isSaveShortcut(event, shortcuts)`: the configured `saveSql` (default `Mod+S`).
pub fn is_save_shortcut(event: &KeyDownEvent, cx: &App) -> bool {
    use crate::settings::editor::{EditorSettingsView, Platform};
    use crate::sidebar::actions::{matches_shortcut, KeyInput};
    let view = cx.try_global::<EditorSettingsView>();
    let shortcut = view.and_then(|view| view.shortcut("saveSql")).unwrap_or_else(|| "Mod+S".to_owned());
    let mac = view.map_or(Platform::current(), |view| view.platform()) == Platform::Mac;
    matches_shortcut(&KeyInput::from_keystroke(&event.keystroke), &shortcut, mac)
}

/// `saveShortcutLabel` (`DG:568`): `formatShortcut(shortcuts.saveSql)`.
pub fn save_shortcut_label(cx: &App) -> String {
    cx.try_global::<crate::settings::editor::EditorSettingsView>()
        .map(|view| view.shortcut_label("saveSql"))
        .unwrap_or_else(|| format!("{}+S", crate::query::result_pane::shortcut_modifier()))
}

/// The options in Vue's order (`DG:11547-11551`).
pub const STATUS_FILTERS: [RowStatusFilter; 5] = [
    RowStatusFilter::All,
    RowStatusFilter::Changed,
    RowStatusFilter::Edited,
    RowStatusFilter::New,
    RowStatusFilter::Deleted,
];

/// The `SelectItem` value.
pub fn status_filter_value(filter: RowStatusFilter) -> &'static str {
    match filter {
        RowStatusFilter::All => "all",
        RowStatusFilter::Changed => "changed",
        RowStatusFilter::Edited => "edited",
        RowStatusFilter::New => "new",
        RowStatusFilter::Deleted => "deleted",
    }
}

/// The `SelectItem` label key.
pub fn status_filter_key(filter: RowStatusFilter) -> &'static str {
    match filter {
        RowStatusFilter::All => "grid.filterAllRows",
        RowStatusFilter::Changed => "grid.filterChangedRows",
        RowStatusFilter::Edited => "grid.statusEdited",
        RowStatusFilter::New => "grid.statusNew",
        RowStatusFilter::Deleted => "grid.statusDeleted",
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use dbx_core::data_grid_sql::DataGridSaveGuard;
    use serde_json::json;

    use super::*;

    /// Records every call; answers from the fields.
    struct Fake {
        log: Rc<RefCell<Vec<String>>>,
        unlock: bool,
        prepared: Result<DataGridSavePreparation, String>,
        counts: Vec<Result<Option<Value>, String>>,
        production: bool,
        executed: Result<i64, String>,
        history: Rc<RefCell<Vec<HistoryEntry>>>,
        paths: Rc<RefCell<Vec<ExecPath>>>,
    }

    impl Fake {
        fn new(statements: &[&str]) -> Self {
            Self {
                log: Rc::default(),
                unlock: true,
                prepared: Ok(prepared(statements)),
                counts: Vec::new(),
                production: true,
                executed: Ok(1),
                history: Rc::default(),
                paths: Rc::default(),
            }
        }
        fn log(&self) -> Vec<String> {
            self.log.borrow().clone()
        }
    }

    fn prepared(statements: &[&str]) -> DataGridSavePreparation {
        DataGridSavePreparation {
            validation_error: None,
            statements: statements.iter().map(|s| s.to_string()).collect(),
            rollback_statements: vec!["UPDATE t SET v = 'old' WHERE id = 1".into()],
            execution_schema: None,
            keyless_guards: Vec::new(),
        }
    }

    impl SavePorts for Fake {
        fn unlock_read_only(&mut self, _: &ConnectionConfig, describe: String) -> LocalBoxFuture<'static, bool> {
            self.log.borrow_mut().push(format!("unlock:{describe}"));
            futures::future::ready(self.unlock).boxed_local()
        }
        fn saving_started(&mut self) {
            self.log.borrow_mut().push("saving".into());
        }
        fn prepare(
            &mut self,
            _: DataGridSaveStatementOptions,
            _: Option<String>,
        ) -> LocalBoxFuture<'static, Result<DataGridSavePreparation, String>> {
            self.log.borrow_mut().push("prepare".into());
            futures::future::ready(self.prepared.clone()).boxed_local()
        }
        fn guard_count(
            &mut self,
            sql: String,
            _: Option<String>,
            txn: Option<String>,
        ) -> LocalBoxFuture<'static, Result<Option<Value>, String>> {
            self.log.borrow_mut().push(format!("guard:{sql}:{}", txn.unwrap_or_default()));
            let answer = if self.counts.is_empty() { Ok(Some(json!(1))) } else { self.counts.remove(0) };
            futures::future::ready(answer).boxed_local()
        }
        fn confirm_production(&mut self, sql: String, _: ProductionAssessment) -> LocalBoxFuture<'static, bool> {
            self.log.borrow_mut().push(format!("production:{sql}"));
            futures::future::ready(self.production).boxed_local()
        }
        fn execute(
            &mut self,
            path: ExecPath,
            _: Vec<String>,
            _: Option<String>,
        ) -> LocalBoxFuture<'static, Result<i64, String>> {
            self.log.borrow_mut().push("execute".into());
            self.paths.borrow_mut().push(path);
            futures::future::ready(self.executed.clone()).boxed_local()
        }
        fn record_history(&mut self, entry: HistoryEntry) -> LocalBoxFuture<'static, ()> {
            self.log.borrow_mut().push("history".into());
            self.history.borrow_mut().push(entry);
            futures::future::ready(()).boxed_local()
        }
        fn scrub(&mut self, text: String) -> LocalBoxFuture<'static, String> {
            futures::future::ready(text.replace("hunter2", "******")).boxed_local()
        }
    }

    fn config(read_only: bool, production: bool) -> ConnectionConfig {
        serde_json::from_value(json!({
            "id": "c1", "name": "Conn", "db_type": "postgres", "host": "127.0.0.1", "port": 5432,
            "username": "u", "password": "hunter2", "read_only": read_only,
            "is_production": production,
        }))
        .expect("config")
    }

    fn options() -> DataGridSaveStatementOptions {
        serde_json::from_value(json!({
            "tableMeta": { "tableName": "t", "columns": [], "primaryKeys": ["id"] },
            "columns": ["id", "v"], "rows": [], "dirtyRows": [], "deletedRows": [], "newRows": [],
        }))
        .expect("options")
    }

    fn input(config: Option<ConnectionConfig>) -> SaveInput {
        SaveInput {
            options: options(),
            driver_profile: None,
            db_type: Some(DatabaseType::Postgres),
            config,
            database: "app".into(),
            manual_txn: None,
            use_transaction: true,
            has_backend_target: true,
            counts: ChangeCounts { inserted: 0, updated: 1, deleted: 0 },
            history: HistoryTarget {
                connection_id: "c1".into(),
                connection_name: "Conn".into(),
                database: "app".into(),
                schema: Some("public".into()),
                table: "t".into(),
            },
        }
    }

    fn run(input: SaveInput, fake: &mut Fake) -> PipelineReport {
        futures::executor::block_on(run_pipeline(input, fake))
    }

    #[test]
    fn exec_path_matches_vue() {
        assert_eq!(exec_path(Some("txn-1"), true, 3), ExecPath::ManualTransaction("txn-1".into()));
        assert_eq!(exec_path(Some("txn-1"), false, 1), ExecPath::ManualTransaction("txn-1".into()));
        assert_eq!(exec_path(Some(""), true, 2), ExecPath::Transaction);
        assert_eq!(exec_path(None, true, 2), ExecPath::Transaction);
        // One statement, or no transaction support: `executeBatch`.
        assert_eq!(exec_path(None, true, 1), ExecPath::OneByOne);
        assert_eq!(exec_path(None, false, 5), ExecPath::OneByOne);
    }

    #[test]
    fn save_guard_order_matches_vue() {
        let mut fake = Fake::new(&["UPDATE t SET v = 'x' WHERE id = 1", "DELETE FROM t WHERE id = 2"]);
        let mut prepared = fake.prepared.clone().unwrap();
        prepared.keyless_guards = vec![DataGridSaveGuard {
            sql: "SELECT COUNT(*) FROM t WHERE (v = 'a')".into(),
            max_matched_rows: 1,
            message: "ambiguous".into(),
        }];
        fake.prepared = Ok(prepared);
        let report = run(input(Some(config(true, true))), &mut fake);
        assert_eq!(report.outcome, SaveOutcome::Saved { affected: Some(1) });
        assert_eq!(
            report.steps,
            vec![
                SaveStep::ReadOnlyUnlock,
                SaveStep::Prepare,
                SaveStep::Validate,
                SaveStep::KeylessGuards,
                SaveStep::Production,
                SaveStep::Execute,
                SaveStep::History,
            ]
        );
        let log = fake.log();
        assert_eq!(log[0], "unlock:UPDATE: 1 row(s)");
        assert_eq!(&log[1..3], ["saving", "prepare"]);
        assert!(log[3].starts_with("guard:SELECT COUNT(*)"));
        // The production dialog shows the statements joined by newlines (`UE:1931`).
        assert_eq!(log[4], "production:UPDATE t SET v = 'x' WHERE id = 1\nDELETE FROM t WHERE id = 2");
        assert_eq!(&log[5..], ["execute", "history"]);
        assert_eq!(fake.paths.borrow().as_slice(), [ExecPath::Transaction]);
    }

    #[test]
    fn commit_has_no_generic_confirm() {
        // A plain connection: no read-only, no production, so no dialog at all.
        let mut fake = Fake::new(&["UPDATE t SET v = 'x' WHERE id = 1"]);
        let report = run(input(Some(config(false, false))), &mut fake);
        assert_eq!(report.outcome, SaveOutcome::Saved { affected: Some(1) });
        assert!(!fake.log().iter().any(|entry| entry.starts_with("unlock") || entry.starts_with("production")));
        assert_eq!(report.steps, vec![SaveStep::Prepare, SaveStep::Validate, SaveStep::Execute, SaveStep::History]);
    }

    #[test]
    fn production_save_asks_every_time() {
        for _ in 0..2 {
            let mut fake = Fake::new(&["UPDATE t SET v = 'x' WHERE id = 1"]);
            let report = run(input(Some(config(false, true))), &mut fake);
            assert!(report.steps.contains(&SaveStep::Production));
            assert_eq!(report.outcome, SaveOutcome::Saved { affected: Some(1) });
        }
        // Declined: nothing is sent and nothing is recorded; the changes stay.
        let mut fake = Fake::new(&["UPDATE t SET v = 'x' WHERE id = 1"]);
        fake.production = false;
        let report = run(input(Some(config(false, true))), &mut fake);
        assert_eq!(report.outcome, SaveOutcome::Cancelled);
        assert!(!fake.log().contains(&"execute".to_string()));
        assert!(fake.history.borrow().is_empty());
    }

    #[test]
    fn read_only_connection_needs_unlock_before_prepare() {
        let mut fake = Fake::new(&["UPDATE t SET v = 'x' WHERE id = 1"]);
        fake.unlock = false;
        let report = run(input(Some(config(true, false))), &mut fake);
        assert_eq!(report.outcome, SaveOutcome::Cancelled);
        assert_eq!(report.steps, vec![SaveStep::ReadOnlyUnlock]);
        assert_eq!(fake.log(), vec!["unlock:UPDATE: 1 row(s)".to_string()]);
    }

    #[test]
    fn manual_transaction_save_and_guards_run_in_the_session() {
        let mut fake = Fake::new(&["UPDATE t SET v = 'x' WHERE id = 1", "UPDATE t SET v = 'y' WHERE id = 2"]);
        let mut prepared = fake.prepared.clone().unwrap();
        prepared.keyless_guards =
            vec![DataGridSaveGuard { sql: "SELECT 1".into(), max_matched_rows: 1, message: "m".into() }];
        fake.prepared = Ok(prepared);
        let mut input = input(Some(config(false, false)));
        input.manual_txn = Some("txn-7".into());
        let report = run(input, &mut fake);
        assert_eq!(report.outcome, SaveOutcome::Saved { affected: Some(1) });
        assert!(fake.log().contains(&"guard:SELECT 1:txn-7".to_string()));
        assert_eq!(fake.paths.borrow().as_slice(), [ExecPath::ManualTransaction("txn-7".into())]);
    }

    #[test]
    fn keyless_guard_blocks_ambiguous_write_in_the_pipeline() {
        let mut fake = Fake::new(&["UPDATE t SET v = 'x' WHERE (v = 'a')"]);
        let mut prepared = fake.prepared.clone().unwrap();
        prepared.keyless_guards =
            vec![DataGridSaveGuard { sql: "SELECT 2".into(), max_matched_rows: 1, message: "two rows".into() }];
        fake.prepared = Ok(prepared);
        fake.counts = vec![Ok(Some(json!("2")))];
        let report = run(input(Some(config(false, false))), &mut fake);
        assert_eq!(report.outcome, SaveOutcome::Interrupted(Some("two rows".into())));
        assert!(!fake.log().contains(&"execute".to_string()));
    }

    #[test]
    fn keyless_guard_unverified_refuses() {
        for answer in [Ok(None), Ok(Some(json!("many"))), Ok(Some(json!({ "n": 1 })))] {
            let mut fake = Fake::new(&["DELETE FROM t WHERE (v = 'a')"]);
            let mut prepared = fake.prepared.clone().unwrap();
            prepared.keyless_guards =
                vec![DataGridSaveGuard { sql: "SELECT n".into(), max_matched_rows: 1, message: "m".into() }];
            fake.prepared = Ok(prepared);
            fake.counts = vec![answer];
            let report = run(input(Some(config(false, false))), &mut fake);
            assert_eq!(report.outcome, SaveOutcome::Interrupted(Some(KEYLESS_GUARD_UNVERIFIED_ERROR.into())));
            assert!(!fake.log().contains(&"execute".to_string()));
        }
        // No connection to count against: refused before any count.
        let mut fake = Fake::new(&["DELETE FROM t WHERE (v = 'a')"]);
        let mut prepared = fake.prepared.clone().unwrap();
        prepared.keyless_guards =
            vec![DataGridSaveGuard { sql: "SELECT n".into(), max_matched_rows: 1, message: "m".into() }];
        fake.prepared = Ok(prepared);
        let mut input = input(None);
        input.has_backend_target = false;
        let report = run(input, &mut fake);
        assert_eq!(report.outcome, SaveOutcome::Interrupted(Some(KEYLESS_GUARD_UNVERIFIED_ERROR.into())));
    }

    #[test]
    fn validation_error_and_empty_statements_keep_pending() {
        let mut fake = Fake::new(&[]);
        let mut prepared = prepared(&[]);
        prepared.validation_error = Some("Duplicate primary key".into());
        fake.prepared = Ok(prepared);
        let report = run(input(None), &mut fake);
        assert_eq!(report.outcome, SaveOutcome::Interrupted(Some("Duplicate primary key".into())));
        assert_eq!(report.steps, vec![SaveStep::Prepare, SaveStep::Validate]);

        let mut fake = Fake::new(&[]);
        let report = run(input(None), &mut fake);
        assert_eq!(report.outcome, SaveOutcome::Interrupted(None));
    }

    #[test]
    fn failed_execute_records_failure_and_scrubs_the_banner() {
        let mut fake = Fake::new(&["UPDATE t SET v = 'x' WHERE id = 1"]);
        fake.executed = Err("password authentication failed: hunter2".into());
        let report = run(input(Some(config(false, false))), &mut fake);
        assert_eq!(report.outcome, SaveOutcome::Interrupted(Some("password authentication failed: ******".into())));
        let history = fake.history.borrow();
        let entry = &history[0];
        assert!(!entry.success && entry.affected_rows.is_none() && entry.rollback_sql.is_none());
        assert_eq!(entry.operation, "UPDATE");
        assert_eq!(entry.activity_kind, "data_change");
        let details: Value = serde_json::from_str(entry.details_json.as_deref().unwrap()).unwrap();
        assert_eq!(details["rollback_statement_count"], json!(0));
        // A1: the secret is gone from every stored copy, not only from the banner.
        assert_eq!(entry.error.as_deref(), Some("password authentication failed: ******"));
        assert_eq!(details["error"], json!("password authentication failed: ******"));
        assert!(!entry.details_json.as_deref().unwrap().contains("hunter2"));
    }

    #[test]
    fn nothing_pending_is_nothing() {
        let mut fake = Fake::new(&["UPDATE t SET v = 1"]);
        let mut input = input(Some(config(true, true)));
        input.counts = ChangeCounts::default();
        let report = run(input, &mut fake);
        assert_eq!(report.outcome, SaveOutcome::Nothing);
        assert!(fake.log().is_empty());
    }

    #[test]
    fn history_entry_matches_vue() {
        let target = HistoryTarget {
            connection_id: "c1".into(),
            connection_name: "Conn".into(),
            database: "app".into(),
            schema: None,
            table: "items".into(),
        };
        let counts = ChangeCounts { inserted: 2, updated: 0, deleted: 1 };
        let entry = data_change_history_entry(
            &target,
            &["INSERT 1".into(), "INSERT 2".into(), "DELETE 3".into()],
            &["DELETE 1".into()],
            12,
            counts,
            Ok(None),
        );
        assert_eq!(entry.sql, "INSERT 1\nINSERT 2\nDELETE 3");
        assert_eq!(entry.operation, "DATA CHANGE");
        assert_eq!(entry.target, "items");
        assert_eq!(entry.affected_rows, Some(3));
        assert_eq!(entry.rollback_sql.as_deref(), Some("DELETE 1"));
        assert_eq!(
            entry.details_json.as_deref(),
            Some(
                r#"{"table":"items","inserted_rows":2,"updated_rows":0,"deleted_rows":1,"statement_count":3,"rollback_statement_count":1}"#
            )
        );
        assert_eq!(ChangeCounts { inserted: 1, updated: 0, deleted: 0 }.operation(), "INSERT");
        assert_eq!(counts.describe(), "INSERT: 2 row(s)\nDELETE: 1 row(s)");
        assert_eq!(ChangeCounts::default().describe(), "DATA GRID WRITE");
    }

    #[test]
    fn hive_error_is_explained() {
        let message = "Error 10294: Attempt to do update or delete using transaction manager";
        assert_eq!(normalize_save_error(Some(DatabaseType::Hive), message), HIVE_UPDATE_DELETE_ERROR);
        assert_eq!(normalize_save_error(Some(DatabaseType::Postgres), message), message);
    }

    #[test]
    fn status_filter_values_follow_vue() {
        let values: Vec<_> = STATUS_FILTERS.into_iter().map(status_filter_value).collect();
        assert_eq!(values, ["all", "changed", "edited", "new", "deleted"]);
        assert_eq!(status_filter_key(RowStatusFilter::Changed), "grid.filterChangedRows");
    }
}
