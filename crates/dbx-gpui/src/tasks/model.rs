//! The background-task tracker model: a pure-Rust port of Vue `useExportTracker`
//! (`apps/desktop/src/composables/useExportTracker.ts`, cited as `ET:<line>`).
//!
//! Time comes from [`Clock`] (`Date.now()`); per-task callbacks (`onOpen`, `onRemove`, custom
//! cancel handlers) live in the entity wrapper, so the model only records which tasks are
//! openable and which have a custom cancel handler registered (Ruling R5).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use dbx_app::export::TableExportProgress;
use dbx_core::database_export::{ExportProgress, ExportStatus};
use dbx_core::sql::{SqlFileProgress, SqlFileStatus};
use dbx_core::transfer::{TransferProgress, TransferRequest, TransferStatus};

use crate::grid::export::progress::format_data_transfer_duration;
use crate::query::guards::Clock;

/// `BackgroundTaskKind` (ET:5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskKind {
    TableExport,
    DatabaseExport,
    SqlFile,
    DataTransfer,
    MultiDbExecution,
    SchemaDiff,
    DataCompare,
}

/// `BackgroundTaskStatus` (ET:6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskStatus {
    Running,
    Writing,
    Cancelling,
    Done,
    Error,
    Cancelled,
}

impl TaskStatus {
    /// Counted by `activeCount` (ET:386).
    pub fn is_active(self) -> bool {
        matches!(self, Self::Running | Self::Writing | Self::Cancelling)
    }

    /// `Done`, `Error` or `Cancelled` (ET:631, 734, 743).
    pub fn is_finished(self) -> bool {
        matches!(self, Self::Done | Self::Error | Self::Cancelled)
    }
}

/// `DatabaseExportSource` (ET:7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DatabaseExportSource {
    Manual,
    Scheduled,
}

/// `DataTransferFailure` (ET:9-13).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataTransferFailure {
    pub table: String,
    pub error: String,
    pub truncated: bool,
}

/// `SqlFileFailure` (ET:15-22).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SqlFileFailure {
    pub statement_index: usize,
    pub statement_summary: String,
    pub error: String,
    pub file_index: Option<usize>,
    pub file_name: Option<String>,
    pub truncated: bool,
}

/// `SqlFileFailureContext` (ET:24-27).
#[derive(Clone, Debug, Default)]
pub struct SqlFileFailureContext {
    pub file_index: Option<usize>,
    pub file_name: Option<String>,
}

/// The transfer target recorded by `startDataTransferTask` (ET:56-60, 574-578). `tables`
/// holds the target-cased names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransferTarget {
    pub connection_id: String,
    pub catalog: Option<String>,
    pub database: String,
    pub schema: String,
    pub tables: Vec<String>,
}

/// `CompareTaskProgress` without its `status` and `errorMessage`, which `update_compare`
/// takes separately (ET:89-103). Field `x` is Vue's `compareX`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CompareProgress {
    pub phase: Option<String>,
    pub current: Option<usize>,
    pub total: Option<usize>,
    pub current_object: Option<String>,
    pub result_count: Option<usize>,
    pub same_count: Option<usize>,
    pub different_count: Option<usize>,
    pub failed_count: Option<usize>,
    pub added_count: Option<usize>,
    pub removed_count: Option<usize>,
    pub modified_count: Option<usize>,
}

/// `MultiDbExecutionTaskProgress.status` (ET:113).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MultiDbRunStatus {
    #[default]
    Running,
    Completed,
    Cancelled,
}

/// `MultiDbExecutionTaskProgress.currentTarget` (ET:117).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MultiDbTarget {
    pub connection_id: String,
    pub catalog: Option<String>,
    pub database: String,
    pub schema: Option<String>,
}

/// `MultiDbExecutionTaskProgress` (ET:105-119).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MultiDbProgress {
    pub source_tab_id: String,
    pub total: usize,
    pub completed: usize,
    pub success_count: usize,
    pub failure_count: usize,
    pub skipped_count: usize,
    pub not_executed_count: usize,
    pub status: MultiDbRunStatus,
    pub started_at: u64,
    pub finished_at: Option<u64>,
    pub elapsed_ms: Option<u128>,
    pub current_target: Option<MultiDbTarget>,
    pub error_message: Option<String>,
}

/// `ExportTask` (ET:29-87). Vue's optional numeric fields default to 0 / empty here; the
/// timestamps stay optional because a SQL-file task has none (ET:442-465).
#[derive(Clone, Debug)]
pub struct BackgroundTask {
    pub id: String,
    pub kind: TaskKind,
    /// Vue `tableName`: the row title.
    pub label: String,
    pub format: String,
    pub file_path: String,
    pub rows_exported: u64,
    pub total_rows: Option<u64>,
    pub status: TaskStatus,
    pub error_message: Option<String>,
    pub database_export_source: Option<DatabaseExportSource>,
    pub current_object: String,
    pub preparing: bool,
    pub object_index: usize,
    pub total_objects: usize,
    pub overall_percent: Option<u8>,
    pub statement_index: usize,
    pub success_count: usize,
    pub failure_count: usize,
    pub affected_rows: u64,
    pub elapsed_ms: Option<u128>,
    pub statement_summary: String,
    pub table_index: usize,
    pub total_tables: usize,
    pub current_table: String,
    pub target: Option<TransferTarget>,
    /// Shared, so a clone of the task (the popover's row snapshot) never deep-copies the up to
    /// 128 KiB / 2 MiB of failure details; the model writes through `Arc::make_mut`.
    pub transfer_failures: Arc<Vec<DataTransferFailure>>,
    pub transfer_failures_omitted: usize,
    pub sql_file_failures: Arc<Vec<SqlFileFailure>>,
    pub sql_file_failures_omitted: usize,
    pub compare: Option<CompareProgress>,
    pub multi_db: Option<MultiDbProgress>,
    /// Vue `canCancel !== false` (ET:84, 763).
    pub can_cancel: bool,
    /// Vue `onOpen` is set (ET:85).
    pub openable: bool,
    pub started_at: Option<u64>,
    pub finished_at: Option<u64>,
}

impl BackgroundTask {
    /// The fields every `add*` sets (ET:404-415): no progress, `Running`, no error.
    fn new(id: &str, kind: TaskKind, label: &str, format: &str, file_path: &str) -> Self {
        Self {
            id: id.to_string(),
            kind,
            label: label.to_string(),
            format: format.to_string(),
            file_path: file_path.to_string(),
            rows_exported: 0,
            total_rows: None,
            status: TaskStatus::Running,
            error_message: None,
            database_export_source: None,
            current_object: String::new(),
            preparing: false,
            object_index: 0,
            total_objects: 0,
            overall_percent: None,
            statement_index: 0,
            success_count: 0,
            failure_count: 0,
            affected_rows: 0,
            elapsed_ms: None,
            statement_summary: String::new(),
            table_index: 0,
            total_tables: 0,
            current_table: String::new(),
            target: None,
            transfer_failures: Arc::default(),
            transfer_failures_omitted: 0,
            sql_file_failures: Arc::default(),
            sql_file_failures_omitted: 0,
            compare: None,
            multi_db: None,
            can_cancel: true,
            openable: false,
            started_at: None,
            finished_at: None,
        }
    }

    /// `finishExportTask` / `finishDataTransferTask` (ET:336-343): the first terminal
    /// timestamp wins.
    fn finish(&mut self, now: u64) {
        self.finished_at.get_or_insert(now);
    }
}

// ET:121-129.
pub const MAX_TRANSFER_FAILURE_DETAILS: usize = 100;
pub const MAX_TRANSFER_FAILURE_DETAIL_BYTES: usize = 128 * 1024;
pub const MAX_TRANSFER_FAILURE_ERROR_BYTES: usize = 8 * 1024;
pub const MAX_SQL_FILE_FAILURE_DETAILS: usize = 500;
pub const MAX_SQL_FILE_FAILURE_DETAIL_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_SQL_FILE_FAILURE_ERROR_BYTES: usize = 8 * 1024;
pub const MAX_SQL_FILE_FAILURE_SUMMARY_BYTES: usize = 2 * 1024;
const MAX_SQL_FILE_FAILURE_NAME_BYTES: usize = 1024;
const MAX_TRACKED_OMITTED_FAILURES: usize = 4096;

/// Which backend cancel `cancelTask` runs (ET:761-779).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelRoute {
    /// A registered custom handler (`taskCancelHandlers`), run by the entity wrapper.
    Handler,
    DatabaseExport,
    SqlFile,
    Transfer,
    TableExport,
}

/// The outcome of the pre-run half of `startDataTransferTask` (ET:563-590).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferBegin {
    /// `activeTransferRuns` already holds the id (ET:579): do not start another request.
    AlreadyRunning,
    /// An active transfer writes one of the target tables (ET:581-588); the task is `Error`.
    Blocked,
    /// The run is registered; the caller starts the transfer and later calls
    /// [`TaskTracker::end_transfer_run`].
    Start,
}

/// `TransferFailureState` (ET:131-137).
struct TransferFailureState {
    indexes: HashMap<String, usize>,
    retained_bytes: usize,
    omitted_hashes: HashSet<u32>,
    local_omitted_count: usize,
    replay_omitted_count: usize,
}

/// `sqlFileFailureKey` (ET:241-243): `${fileIndex ?? -1}:${statementIndex}`.
type SqlFileFailureKey = (Option<usize>, usize);

/// `SqlFileFailureState` (ET:139-144).
struct SqlFileFailureState {
    indexes: HashMap<SqlFileFailureKey, usize>,
    retained_bytes: usize,
    omitted_keys: HashSet<SqlFileFailureKey>,
    omitted_count: usize,
}

/// The tracker (`taskMap`, `activeTransferRuns`, `taskCancelHandlers` and the failure-state
/// maps, ET:146-150).
pub struct TaskTracker {
    /// `taskMap` in Map (insertion) order; re-adding an id replaces the row in place.
    tasks: Vec<BackgroundTask>,
    active_transfer_runs: HashSet<String>,
    custom_cancel: HashSet<String>,
    transfer_failure_states: HashMap<String, TransferFailureState>,
    sql_file_failure_states: HashMap<String, SqlFileFailureState>,
    clock: Arc<dyn Clock>,
}

impl TaskTracker {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            tasks: Vec::new(),
            active_transfer_runs: HashSet::new(),
            custom_cancel: HashSet::new(),
            transfer_failure_states: HashMap::new(),
            sql_file_failure_states: HashMap::new(),
            clock,
        }
    }

    /// `tasks` (ET:384), in insertion order; the popover reverses it.
    pub fn tasks(&self) -> &[BackgroundTask] {
        &self.tasks
    }

    pub fn task(&self, id: &str) -> Option<&BackgroundTask> {
        self.tasks.iter().find(|task| task.id == id)
    }

    /// `activeCount` (ET:386).
    pub fn active_count(&self) -> usize {
        self.tasks.iter().filter(|task| task.status.is_active()).count()
    }

    /// `failedCount` (EP:54).
    pub fn failed_count(&self) -> usize {
        self.tasks.iter().filter(|task| task.status == TaskStatus::Error).count()
    }

    /// `finishedCount` (EP:53).
    pub fn finished_count(&self) -> usize {
        self.tasks.iter().filter(|task| task.status.is_finished()).count()
    }

    fn now(&self) -> u64 {
        self.clock.now_ms()
    }

    /// `Date.now()` on the tracker's clock: the popover's live elapsed time (EP:204-208) reads it.
    pub fn now_ms(&self) -> u64 {
        self.now()
    }

    fn index_of(&self, id: &str) -> Option<usize> {
        self.tasks.iter().position(|task| task.id == id)
    }

    /// `taskMap.set`: an existing id keeps its position.
    fn put(&mut self, task: BackgroundTask) {
        match self.index_of(&task.id) {
            Some(index) => self.tasks[index] = task,
            None => self.tasks.push(task),
        }
    }

    /// `addTask` (ET:402-418). Returns the task id (`exportId ?? generateUUID()`).
    pub fn add_table_export(&mut self, label: &str, format: &str, file_path: &str, id: Option<String>) -> String {
        let id = id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let mut task = BackgroundTask::new(&id, TaskKind::TableExport, label, format, file_path);
        task.started_at = Some(self.now());
        self.put(task);
        id
    }

    /// `addDatabaseExportTask` (ET:420-440).
    pub fn add_database_export(&mut self, id: &str, label: &str, file_path: &str, source: DatabaseExportSource) {
        let mut task = BackgroundTask::new(id, TaskKind::DatabaseExport, label, "sql", file_path);
        task.database_export_source = Some(source);
        task.preparing = true;
        task.started_at = Some(self.now());
        self.put(task);
    }

    /// `addSqlFileTask` (ET:442-465). No `started_at`: the row shows the backend's elapsed time.
    pub fn add_sql_file(&mut self, id: &str, file_name: &str, file_path: &str) {
        self.sql_file_failure_states.remove(id);
        let mut task = BackgroundTask::new(id, TaskKind::SqlFile, file_name, "sql", file_path);
        task.elapsed_ms = Some(0);
        self.put(task);
    }

    /// `addDataTransferTask` (ET:467-488).
    pub fn add_data_transfer(&mut self, id: &str, label: &str, total_tables: usize) {
        self.transfer_failure_states.remove(id);
        let mut task = BackgroundTask::new(id, TaskKind::DataTransfer, label, "transfer", "");
        task.total_tables = total_tables;
        task.started_at = Some(self.now());
        self.put(task);
    }

    /// `addCompareTask` (ET:490-519). `kind` is `SchemaDiff` or `DataCompare`.
    pub fn add_compare(&mut self, kind: TaskKind, id: &str, label: &str, openable: bool) {
        debug_assert!(matches!(kind, TaskKind::SchemaDiff | TaskKind::DataCompare));
        let mut task = BackgroundTask::new(id, kind, label, "compare", "");
        task.compare = Some(CompareProgress {
            current: Some(0),
            total: Some(0),
            current_object: Some(String::new()),
            ..CompareProgress::default()
        });
        task.can_cancel = false;
        task.openable = openable;
        task.started_at = Some(self.now());
        self.put(task);
    }

    /// `addMultiDbExecutionTask` (ET:521-538). The source tab id arrives with the first
    /// progress (`MultiDbProgress::source_tab_id`).
    pub fn add_multi_db_execution(&mut self, id: &str, label: &str, openable: bool) {
        let mut task = BackgroundTask::new(id, TaskKind::MultiDbExecution, label, "sql", "");
        task.openable = openable;
        task.started_at = Some(self.now());
        self.put(task);
    }

    /// `updateTableExportTask` (ET:623-632).
    pub fn update_table_export(&mut self, id: &str, progress: &TableExportProgress) {
        let now = self.now();
        let Some(index) = self.index_of(id) else { return };
        let task = &mut self.tasks[index];
        if !progress.table_name.is_empty() {
            task.label = progress.table_name.clone();
        }
        task.rows_exported = progress.rows_exported;
        task.total_rows = progress.total_rows;
        task.status = normalize_export_status(&progress.status);
        task.error_message = non_empty(progress.error_message.as_deref());
        if task.status.is_finished() {
            task.finish(now);
        }
    }

    /// `updateDatabaseExportTask` (ET:634-650). `overall_percent` is Vue's
    /// `progress.overallPercent`.
    pub fn update_database_export(&mut self, id: &str, progress: &ExportProgress, overall_percent: Option<f64>) {
        let now = self.now();
        let Some(index) = self.index_of(id) else { return };
        let task = &mut self.tasks[index];
        task.current_object = progress.current_object.clone();
        task.preparing = progress.preparing;
        task.rows_exported = progress.rows_exported;
        task.total_rows = progress.total_rows;
        let next_status = normalize_export_status(&progress.status);
        // ET:642: a late `Running` event cannot undo a pending cancel.
        task.status = if task.status == TaskStatus::Cancelling && next_status == TaskStatus::Running {
            TaskStatus::Cancelling
        } else {
            next_status
        };
        task.error_message = non_empty(progress.error.as_deref());
        task.object_index = progress.object_index;
        task.total_objects = progress.total_objects;
        if let Some(percent) = overall_percent {
            // `Math.max(0, Math.min(100, Math.round(p)))`; NaN saturates to 0.
            task.overall_percent = Some(percent.round().clamp(0.0, 100.0) as u8);
        }
        if task.status.is_finished() {
            task.finish(now);
        }
    }

    /// `markDatabaseExportTaskCancelling` (ET:652-657).
    pub fn mark_database_export_cancelling(&mut self, id: &str) {
        let Some(index) = self.index_of(id) else { return };
        let task = &mut self.tasks[index];
        if task.kind != TaskKind::DatabaseExport || task.status.is_finished() {
            return;
        }
        task.status = TaskStatus::Cancelling;
        task.preparing = false;
    }

    /// `restoreDatabaseExportTaskRunning` (ET:659-662).
    pub fn restore_database_export_running(&mut self, id: &str) {
        let Some(index) = self.index_of(id) else { return };
        let task = &mut self.tasks[index];
        if task.kind == TaskKind::DatabaseExport && task.status == TaskStatus::Cancelling {
            task.status = TaskStatus::Running;
        }
    }

    /// `updateSqlFileTask` (ET:664-678). No terminal timestamp: SQL-file rows show the
    /// backend's `elapsed_ms`.
    pub fn update_sql_file(&mut self, id: &str, progress: &SqlFileProgress, context: Option<&SqlFileFailureContext>) {
        let Some(index) = self.index_of(id) else { return };
        let task = &mut self.tasks[index];
        record_sql_file_failure(task, &mut self.sql_file_failure_states, progress, context);
        task.status = normalize_sql_file_status(progress.status);
        task.error_message = non_empty(progress.error.as_deref());
        task.statement_index = progress.statement_index;
        task.success_count = progress.success_count;
        task.failure_count = progress.failure_count;
        task.affected_rows = progress.affected_rows;
        task.elapsed_ms = Some(progress.elapsed_ms);
        task.statement_summary = progress.statement_summary.clone();
        let attempted = progress.success_count + progress.failure_count;
        task.rows_exported = attempted as u64;
        // `Math.max(statementIndex, success + failure) || null`.
        let total = progress.statement_index.max(attempted);
        task.total_rows = (total > 0).then_some(total as u64);
    }

    /// `updateDataTransferTask` (ET:680-703).
    pub fn update_data_transfer(&mut self, id: &str, progress: &TransferProgress, replayed_omitted: Option<usize>) {
        let now = self.now();
        let Some(index) = self.index_of(id) else { return };
        let task = &mut self.tasks[index];
        let states = &mut self.transfer_failure_states;
        if let Some(replayed) = replayed_omitted {
            let state = transfer_failure_state(states, task);
            state.replay_omitted_count = state.replay_omitted_count.max(replayed);
            sync_transfer_failure_omitted_count(task, state);
        }
        if matches!(progress.status, TransferStatus::Error) && !progress.terminal && !progress.table.is_empty() {
            if let Some(error) = non_empty(progress.error.as_deref()) {
                record_transfer_failure(task, states, &progress.table, &error);
            }
        }
        let next_status = normalize_transfer_status(&progress.status, progress.terminal);
        let had_error = task.status == TaskStatus::Error;
        task.status = if had_error && next_status == TaskStatus::Done { TaskStatus::Error } else { next_status };
        if is_terminal_transfer_progress(progress) {
            task.finish(now);
        }
        // `progress.error || task.errorMessage || null`.
        task.error_message = non_empty(progress.error.as_deref())
            .or_else(|| task.error_message.take().filter(|message| !message.is_empty()));
        task.table_index = progress.table_index;
        task.total_tables = progress.total_tables;
        if !progress.table.is_empty() {
            task.current_table = progress.table.clone();
        }
        if !progress.table.is_empty() || progress.rows_transferred > 0 || task.rows_exported == 0 {
            task.rows_exported = progress.rows_transferred;
        }
        task.total_rows = progress.total_rows.or(task.total_rows);
    }

    /// `updateCompareTask` (ET:705-722). Ignored for non-compare tasks.
    pub fn update_compare(&mut self, id: &str, status: TaskStatus, progress: CompareProgress, error: Option<String>) {
        let now = self.now();
        let Some(index) = self.index_of(id) else { return };
        let task = &mut self.tasks[index];
        if !matches!(task.kind, TaskKind::SchemaDiff | TaskKind::DataCompare) {
            return;
        }
        task.status = status;
        task.compare = Some(progress);
        task.error_message = error;
        if task.status.is_finished() {
            task.finish(now);
        }
    }

    /// `updateMultiDbExecutionTask` (ET:540-561).
    pub fn update_multi_db_execution(&mut self, id: &str, progress: MultiDbProgress) {
        let now = self.now();
        let Some(index) = self.index_of(id) else { return };
        let task = &mut self.tasks[index];
        task.rows_exported = progress.completed as u64;
        task.total_rows = Some(progress.total as u64);
        task.error_message = progress.error_message.clone();
        task.started_at = Some(progress.started_at);
        task.finished_at = progress.finished_at;
        task.elapsed_ms = progress.elapsed_ms;
        task.status = match progress.status {
            MultiDbRunStatus::Running => TaskStatus::Running,
            MultiDbRunStatus::Cancelled => TaskStatus::Cancelled,
            MultiDbRunStatus::Completed if progress.failure_count > 0 => TaskStatus::Error,
            MultiDbRunStatus::Completed => TaskStatus::Done,
        };
        task.multi_db = Some(progress);
        if task.status.is_finished() {
            task.finish(now);
        }
    }

    /// The pre-run half of `startDataTransferTask` (ET:563-590). `Blocked` sets `Error` with
    /// `overlap_message(first five tables)` and freezes `finished_at`.
    pub fn begin_data_transfer(
        &mut self,
        request: &TransferRequest,
        label: &str,
        overlap_message: impl FnOnce(&[String]) -> String,
    ) -> TransferBegin {
        let id = request.transfer_id.as_str();
        if self.index_of(id).is_none() {
            self.add_data_transfer(id, label, request.tables.len());
        }
        let now = self.now();
        let index = self.index_of(id).expect("transfer task was just added");
        let task = &mut self.tasks[index];
        task.started_at.get_or_insert(now);
        task.target = Some(TransferTarget {
            connection_id: request.target_connection_id.clone(),
            catalog: request.target_catalog.clone(),
            database: request.target_database.clone(),
            schema: request.target_schema.clone(),
            tables: request.tables.iter().map(|table| request.target_table_name(table)).collect(),
        });
        if self.active_transfer_runs.contains(id) {
            return TransferBegin::AlreadyRunning;
        }

        let overlapping = self.find_active_overlapping_transfer(request);
        if !overlapping.is_empty() {
            let visible = &overlapping[..overlapping.len().min(5)];
            let message = overlap_message(visible);
            let task = &mut self.tasks[index];
            task.status = TaskStatus::Error;
            task.error_message = Some(message);
            task.finish(now);
            return TransferBegin::Blocked;
        }

        self.active_transfer_runs.insert(id.to_string());
        TransferBegin::Start
    }

    /// `findActiveOverlappingTransfer` (ET:366-381).
    fn find_active_overlapping_transfer(&self, request: &TransferRequest) -> Vec<String> {
        let requested: HashSet<String> = request.tables.iter().map(|table| request.target_table_name(table)).collect();
        for task in &self.tasks {
            if task.id == request.transfer_id || task.kind != TaskKind::DataTransfer {
                continue;
            }
            if !matches!(task.status, TaskStatus::Running | TaskStatus::Writing) {
                continue;
            }
            // A task never started through `begin_data_transfer` has no target (Vue: undefined ids).
            let Some(target) = &task.target else { continue };
            if target.connection_id != request.target_connection_id
                || target.catalog.as_deref().unwrap_or("") != request.target_catalog.as_deref().unwrap_or("")
                || target.database != request.target_database
                || target.schema != request.target_schema
            {
                continue;
            }
            let overlapping: Vec<String> =
                target.tables.iter().filter(|table| requested.contains(*table)).cloned().collect();
            if !overlapping.is_empty() {
                return overlapping;
            }
        }
        Vec::new()
    }

    /// The `catch` branch of `startDataTransferTask` (ET:603-614): a terminal error built from
    /// the task's own counters. The caller still calls [`Self::end_transfer_run`] (`finally`).
    pub fn fail_transfer_start(&mut self, id: &str, message: String) {
        let Some(task) = self.task(id) else { return };
        let progress = TransferProgress {
            transfer_id: id.to_string(),
            table: task.current_table.clone(),
            table_index: task.table_index,
            total_tables: task.total_tables,
            rows_transferred: task.rows_exported,
            total_rows: task.total_rows,
            status: TransferStatus::Error,
            error: Some(message),
            terminal: true,
        };
        self.update_data_transfer(id, &progress, None);
    }

    /// `activeTransferRuns.delete` (ET:616).
    pub fn end_transfer_run(&mut self, id: &str) {
        self.active_transfer_runs.remove(id);
    }

    /// `removeTask` (ET:732-739). Removes the row; true when it was finished, so its
    /// `onRemove` must run.
    pub fn remove(&mut self, id: &str) -> bool {
        let finished = self.task(id).is_some_and(|task| task.status.is_finished());
        self.tasks.retain(|task| task.id != id);
        self.forget(id);
        finished
    }

    /// `clearFinished` (ET:741-751). Removes every finished row and returns their ids, in
    /// order.
    pub fn clear_finished(&mut self) -> Vec<String> {
        let removed: Vec<String> =
            self.tasks.iter().filter(|task| task.status.is_finished()).map(|task| task.id.clone()).collect();
        self.tasks.retain(|task| !task.status.is_finished());
        for id in &removed {
            self.forget(id);
        }
        removed
    }

    /// The per-id cleanup shared by `removeTask` and `clearFinished` (`activeTransferRuns` is
    /// left alone, as in Vue).
    fn forget(&mut self, id: &str) {
        self.custom_cancel.remove(id);
        self.transfer_failure_states.remove(id);
        self.sql_file_failure_states.remove(id);
    }

    /// `registerTaskCancelHandler` / `unregisterTaskCancelHandler` (ET:753-759).
    pub fn set_custom_cancel(&mut self, id: &str, registered: bool) {
        if registered {
            self.custom_cancel.insert(id.to_string());
        } else {
            self.custom_cancel.remove(id);
        }
    }

    /// `cancelTask` (ET:761-779). `None` when the task is unknown, finished, or
    /// `can_cancel == false` (Review Focus 1: a cancel after the terminal event sends nothing).
    pub fn cancel_route(&self, id: &str) -> Option<CancelRoute> {
        let task = self.task(id)?;
        if task.status.is_finished() || !task.can_cancel {
            return None;
        }
        if self.custom_cancel.contains(id) {
            return Some(CancelRoute::Handler);
        }
        Some(match task.kind {
            TaskKind::DatabaseExport => CancelRoute::DatabaseExport,
            TaskKind::SqlFile => CancelRoute::SqlFile,
            TaskKind::DataTransfer => CancelRoute::Transfer,
            _ => CancelRoute::TableExport,
        })
    }
}

/// `isTerminalTransferProgress` (`lib/backend/transferProgress.ts:6-8`).
pub fn is_terminal_transfer_progress(progress: &TransferProgress) -> bool {
    progress.terminal || matches!(progress.status, TransferStatus::Done | TransferStatus::Cancelled)
}

/// `formatDataTransferDuration` (ET:345-358) over a signed millisecond count: negative
/// (Vue: negative or NaN) gives "0 ms".
pub fn format_elapsed_ms(ms: i64) -> String {
    format_data_transfer_duration(Duration::from_millis(u64::try_from(ms).unwrap_or(0)))
}

/// `dataTransferFailureCopyText` (`components/export/failureDetailCopyText.ts:3-5`).
pub fn data_transfer_failure_copy_text(failure: &DataTransferFailure) -> String {
    format!("{}\n{}", failure.table, failure.error)
}

/// `sqlFileFailureCopyText` (`failureDetailCopyText.ts:7-10`): `#index[ fileName]`, the
/// summary when present, then the translated error.
pub fn sql_file_failure_copy_text(failure: &SqlFileFailure, translated_error: &str) -> String {
    let mut heading = format!("#{}", failure.statement_index);
    if let Some(name) = failure.file_name.as_deref().filter(|name| !name.is_empty()) {
        heading.push(' ');
        heading.push_str(name);
    }
    let mut lines = vec![heading.as_str()];
    if !failure.statement_summary.is_empty() {
        lines.push(&failure.statement_summary);
    }
    lines.push(translated_error);
    lines.join("\n")
}

/// JS `value || null` for an optional string.
fn non_empty(value: Option<&str>) -> Option<String> {
    value.filter(|value| !value.is_empty()).map(str::to_string)
}

/// `normalizeExportStatus` (ET:317-320).
fn normalize_export_status(status: &ExportStatus) -> TaskStatus {
    match status {
        ExportStatus::Writing => TaskStatus::Writing,
        ExportStatus::Done => TaskStatus::Done,
        ExportStatus::Error => TaskStatus::Error,
        ExportStatus::Cancelled => TaskStatus::Cancelled,
        ExportStatus::Running => TaskStatus::Running,
    }
}

/// `normalizeSqlFileStatus` (ET:322-327).
fn normalize_sql_file_status(status: SqlFileStatus) -> TaskStatus {
    match status {
        SqlFileStatus::Done => TaskStatus::Done,
        SqlFileStatus::Error => TaskStatus::Error,
        SqlFileStatus::Cancelled => TaskStatus::Cancelled,
        _ => TaskStatus::Running,
    }
}

/// `normalizeTransferStatus` (ET:329-334): a non-terminal per-table error keeps the run going.
fn normalize_transfer_status(status: &TransferStatus, terminal: bool) -> TaskStatus {
    match status {
        TransferStatus::Done => TaskStatus::Done,
        TransferStatus::Error if terminal => TaskStatus::Error,
        TransferStatus::Cancelled => TaskStatus::Cancelled,
        _ => TaskStatus::Running,
    }
}

/// `truncateUtf8` (ET:157-170): whole characters up to `max_bytes`, stopping before the first
/// one that would exceed it.
struct Truncated {
    value: String,
    bytes: usize,
    truncated: bool,
}

fn truncate_utf8(value: &str, max_bytes: usize) -> Truncated {
    if value.len() <= max_bytes {
        return Truncated { value: value.to_string(), bytes: value.len(), truncated: false };
    }
    let mut end = 0;
    for character in value.chars() {
        let width = character.len_utf8();
        if end + width > max_bytes {
            break;
        }
        end += width;
    }
    Truncated { value: value[..end].to_string(), bytes: end, truncated: true }
}

/// `failureTableHash` (ET:172-179): 32-bit FNV-1a over UTF-16 code units, as JS `charCodeAt`.
fn failure_table_hash(value: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for unit in value.encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

/// `getTransferFailureState` (ET:181-195): created lazily from the task's retained failures.
fn transfer_failure_state<'a>(
    states: &'a mut HashMap<String, TransferFailureState>,
    task: &BackgroundTask,
) -> &'a mut TransferFailureState {
    states.entry(task.id.clone()).or_insert_with(|| TransferFailureState {
        indexes: task
            .transfer_failures
            .iter()
            .enumerate()
            .map(|(index, failure)| (failure.table.clone(), index))
            .collect(),
        retained_bytes: task.transfer_failures.iter().map(|failure| failure.table.len() + failure.error.len()).sum(),
        omitted_hashes: HashSet::new(),
        local_omitted_count: task.transfer_failures_omitted,
        replay_omitted_count: 0,
    })
}

/// `syncTransferFailureOmittedCount` (ET:197-199).
fn sync_transfer_failure_omitted_count(task: &mut BackgroundTask, state: &TransferFailureState) {
    task.transfer_failures_omitted = state.local_omitted_count + state.replay_omitted_count;
}

/// `recordOmittedTransferFailure` (ET:201-208): each table counts once, up to 4,096 tables.
fn record_omitted_transfer_failure(task: &mut BackgroundTask, state: &mut TransferFailureState, table: &str) {
    let hash = failure_table_hash(table);
    if state.omitted_hashes.contains(&hash) || state.omitted_hashes.len() >= MAX_TRACKED_OMITTED_FAILURES {
        return;
    }
    state.omitted_hashes.insert(hash);
    state.local_omitted_count += 1;
    sync_transfer_failure_omitted_count(task, state);
}

/// `recordTransferFailure` (ET:210-239).
fn record_transfer_failure(
    task: &mut BackgroundTask,
    states: &mut HashMap<String, TransferFailureState>,
    table: &str,
    error: &str,
) {
    let state = transfer_failure_state(states, task);
    if let Some(&existing_index) = state.indexes.get(table) {
        let existing = &mut Arc::make_mut(&mut task.transfer_failures)[existing_index];
        let previous_error_bytes = existing.error.len();
        let available = (MAX_TRANSFER_FAILURE_ERROR_BYTES as i64).min(
            MAX_TRANSFER_FAILURE_DETAIL_BYTES as i64 - (state.retained_bytes as i64 - previous_error_bytes as i64),
        );
        let next = truncate_utf8(error, available.max(0) as usize);
        existing.error = next.value;
        existing.truncated = next.truncated;
        state.retained_bytes = state.retained_bytes + next.bytes - previous_error_bytes;
        return;
    }

    let table_bytes = table.len();
    let available = (MAX_TRANSFER_FAILURE_ERROR_BYTES as i64)
        .min(MAX_TRANSFER_FAILURE_DETAIL_BYTES as i64 - state.retained_bytes as i64 - table_bytes as i64);
    if task.transfer_failures.len() >= MAX_TRANSFER_FAILURE_DETAILS || available <= 0 {
        record_omitted_transfer_failure(task, state, table);
        return;
    }

    let retained = truncate_utf8(error, available as usize);
    state.indexes.insert(table.to_string(), task.transfer_failures.len());
    state.retained_bytes += table_bytes + retained.bytes;
    Arc::make_mut(&mut task.transfer_failures).push(DataTransferFailure {
        table: table.to_string(),
        error: retained.value,
        truncated: retained.truncated,
    });
}

/// `sqlFileFailureBytes` (ET:245-247).
fn sql_file_failure_bytes(failure: &SqlFileFailure) -> usize {
    failure.statement_summary.len() + failure.error.len() + failure.file_name.as_deref().map_or(0, str::len)
}

/// `getSqlFileFailureState` (ET:249-262): created lazily from the task's retained failures.
fn sql_file_failure_state<'a>(
    states: &'a mut HashMap<String, SqlFileFailureState>,
    task: &BackgroundTask,
) -> &'a mut SqlFileFailureState {
    states.entry(task.id.clone()).or_insert_with(|| SqlFileFailureState {
        indexes: task
            .sql_file_failures
            .iter()
            .enumerate()
            .map(|(index, failure)| ((failure.file_index, failure.statement_index), index))
            .collect(),
        retained_bytes: task.sql_file_failures.iter().map(sql_file_failure_bytes).sum(),
        omitted_keys: HashSet::new(),
        omitted_count: task.sql_file_failures_omitted,
    })
}

/// `recordOmittedSqlFileFailure` (ET:264-269).
fn record_omitted_sql_file_failure(task: &mut BackgroundTask, state: &mut SqlFileFailureState, key: SqlFileFailureKey) {
    if state.omitted_keys.contains(&key) || state.omitted_keys.len() >= MAX_TRACKED_OMITTED_FAILURES {
        return;
    }
    state.omitted_keys.insert(key);
    state.omitted_count += 1;
    task.sql_file_failures_omitted = state.omitted_count;
}

/// `buildSqlFileFailure` (ET:271-288): `None` when the name and summary alone fill the budget.
fn build_sql_file_failure(
    progress: &SqlFileProgress,
    context: Option<&SqlFileFailureContext>,
    available_bytes: usize,
) -> Option<SqlFileFailure> {
    let name = context.and_then(|context| context.file_name.as_deref()).or(progress.file_name.as_deref()).unwrap_or("");
    let retained_name = truncate_utf8(name, MAX_SQL_FILE_FAILURE_NAME_BYTES);
    let retained_summary = truncate_utf8(&progress.statement_summary, MAX_SQL_FILE_FAILURE_SUMMARY_BYTES);
    let fixed_bytes = retained_name.bytes + retained_summary.bytes;
    if fixed_bytes >= available_bytes {
        return None;
    }
    let retained_error = truncate_utf8(
        progress.error.as_deref().unwrap_or(""),
        MAX_SQL_FILE_FAILURE_ERROR_BYTES.min(available_bytes - fixed_bytes),
    );
    let truncated = retained_name.truncated || retained_summary.truncated || retained_error.truncated;
    Some(SqlFileFailure {
        statement_index: progress.statement_index,
        statement_summary: retained_summary.value,
        error: retained_error.value,
        file_index: context.and_then(|context| context.file_index).or(progress.file_index),
        file_name: (!retained_name.value.is_empty()).then_some(retained_name.value),
        truncated,
    })
}

/// `recordSqlFileFailure` (ET:290-315).
fn record_sql_file_failure(
    task: &mut BackgroundTask,
    states: &mut HashMap<String, SqlFileFailureState>,
    progress: &SqlFileProgress,
    context: Option<&SqlFileFailureContext>,
) {
    if progress.status != SqlFileStatus::StatementFailed || progress.error.as_deref().is_none_or(str::is_empty) {
        return;
    }
    let state = sql_file_failure_state(states, task);
    let file_index = context.and_then(|context| context.file_index).or(progress.file_index);
    let key = (file_index, progress.statement_index);
    let existing_index = state.indexes.get(&key).copied();
    let previous_bytes = existing_index.map_or(0, |index| sql_file_failure_bytes(&task.sql_file_failures[index]));
    let available = MAX_SQL_FILE_FAILURE_DETAIL_BYTES.saturating_sub(state.retained_bytes) + previous_bytes;
    let failure = build_sql_file_failure(progress, context, available);

    let failure = match failure {
        Some(failure) if existing_index.is_some() || task.sql_file_failures.len() < MAX_SQL_FILE_FAILURE_DETAILS => {
            failure
        }
        _ => {
            record_omitted_sql_file_failure(task, state, key);
            return;
        }
    };

    if let Some(index) = existing_index {
        state.retained_bytes = state.retained_bytes + sql_file_failure_bytes(&failure) - previous_bytes;
        Arc::make_mut(&mut task.sql_file_failures)[index] = failure;
        return;
    }

    state.indexes.insert(key, task.sql_file_failures.len());
    state.retained_bytes += sql_file_failure_bytes(&failure);
    Arc::make_mut(&mut task.sql_file_failures).push(failure);
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbx_core::transfer::{TransferContent, TransferMode, TransferOwnershipPolicy, TransferTableNameCase};
    use std::sync::atomic::{AtomicU64, Ordering};

    /// `vi.spyOn(Date, "now")` (ETS:25, 80).
    #[derive(Default)]
    struct ManualClock(AtomicU64);

    impl ManualClock {
        fn set(&self, ms: u64) {
            self.0.store(ms, Ordering::SeqCst);
        }
    }

    impl Clock for ManualClock {
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    fn tracker() -> (TaskTracker, Arc<ManualClock>) {
        let clock = Arc::new(ManualClock::default());
        (TaskTracker::new(clock.clone()), clock)
    }

    /// ETS:27-43.
    fn transfer_request(transfer_id: &str, tables: &[&str]) -> TransferRequest {
        TransferRequest {
            transfer_id: transfer_id.to_string(),
            source_connection_id: "source".to_string(),
            source_database: "source_db".to_string(),
            source_schema: "public".to_string(),
            source_catalog: None,
            target_connection_id: "target".to_string(),
            target_database: "target_db".to_string(),
            target_schema: "public".to_string(),
            target_catalog: None,
            tables: tables.iter().map(|table| table.to_string()).collect(),
            create_table: true,
            content: TransferContent::default(),
            objects: Vec::new(),
            mode: TransferMode::Append,
            target_table_name_case: TransferTableNameCase::Preserve,
            quote_target_column_names: true,
            ownership_policy: TransferOwnershipPolicy::default(),
            batch_size: 1000,
            drop_target_before_create: false,
            drop_target_confirmed: false,
        }
    }

    /// ETS:45-57.
    fn transfer_progress(transfer_id: &str, status: TransferStatus, terminal: bool) -> TransferProgress {
        let error = matches!(status, TransferStatus::Error).then(|| "transfer failed".to_string());
        TransferProgress {
            transfer_id: transfer_id.to_string(),
            table: "users".to_string(),
            table_index: 1,
            total_tables: 1,
            rows_transferred: 10,
            total_rows: Some(10),
            status,
            error,
            terminal,
        }
    }

    /// `{ ...transferProgress(id, "error", false), table, error }`.
    fn table_failure(transfer_id: &str, table: &str, error: &str) -> TransferProgress {
        TransferProgress {
            table: table.to_string(),
            error: Some(error.to_string()),
            ..transfer_progress(transfer_id, TransferStatus::Error, false)
        }
    }

    /// ETS:59-72.
    fn sql_file_progress(execution_id: &str, statement_index: usize) -> SqlFileProgress {
        SqlFileProgress {
            execution_id: execution_id.to_string(),
            status: SqlFileStatus::StatementFailed,
            statement_index,
            success_count: 0,
            failure_count: statement_index,
            affected_rows: 0,
            elapsed_ms: statement_index as u128,
            statement_summary: format!("SELECT missing_{statement_index}"),
            error: Some(format!("failure {statement_index}")),
            file_index: None,
            file_name: None,
        }
    }

    fn sql_failure(statement_index: usize, error: &str, file: Option<(usize, &str)>) -> SqlFileFailure {
        SqlFileFailure {
            statement_index,
            statement_summary: format!("SELECT missing_{statement_index}"),
            error: error.to_string(),
            file_index: file.map(|(index, _)| index),
            file_name: file.map(|(_, name)| name.to_string()),
            truncated: false,
        }
    }

    fn table_export_progress(id: &str, status: ExportStatus) -> TableExportProgress {
        TableExportProgress {
            export_id: id.to_string(),
            table_name: String::new(),
            rows_exported: 0,
            total_rows: None,
            status,
            error_message: None,
        }
    }

    fn database_export_progress(id: &str, status: ExportStatus) -> ExportProgress {
        ExportProgress {
            export_id: id.to_string(),
            current_object: String::new(),
            object_index: 0,
            total_objects: 0,
            rows_exported: 0,
            total_rows: None,
            status,
            error: None,
            preparing: false,
            error_count: 0,
            error_summary: None,
        }
    }

    fn overlap_message(tables: &[String]) -> String {
        format!("Another data transfer is already running for target table(s): {}", tables.join(", "))
    }

    fn task<'a>(tracker: &'a TaskTracker, id: &str) -> &'a BackgroundTask {
        tracker.task(id).expect("task exists")
    }

    fn duration(task: &BackgroundTask) -> u64 {
        task.finished_at.expect("finished") - task.started_at.expect("started")
    }

    // ---- data transfer task duration (ETS:91-208) ----

    #[test]
    fn freezes_the_first_successful_terminal_duration() {
        let (mut tracker, clock) = tracker();
        clock.set(1_000);
        tracker.add_data_transfer("success", "users", 1);

        clock.set(4_500);
        tracker.update_data_transfer("success", &transfer_progress("success", TransferStatus::Done, true), None);
        clock.set(9_000);
        tracker.update_data_transfer("success", &transfer_progress("success", TransferStatus::Done, true), None);

        let task = task(&tracker, "success");
        assert_eq!(task.started_at, Some(1_000));
        assert_eq!(task.finished_at, Some(4_500));
        assert_eq!(task.status, TaskStatus::Done);
    }

    #[test]
    fn freezes_error_and_cancelled_terminal_duration() {
        for (id, status, expected) in [
            ("error", TransferStatus::Error, TaskStatus::Error),
            ("cancelled", TransferStatus::Cancelled, TaskStatus::Cancelled),
        ] {
            let (mut tracker, clock) = tracker();
            clock.set(2_000);
            tracker.add_data_transfer(id, "users", 1);

            clock.set(7_250);
            tracker.update_data_transfer(id, &transfer_progress(id, status, true), None);

            let task = task(&tracker, id);
            assert_eq!(duration(task), 5_250, "{id}");
            assert_eq!(task.status, expected, "{id}");
        }
    }

    #[test]
    fn tracks_concurrent_transfer_durations_independently() {
        let (mut tracker, clock) = tracker();
        clock.set(1_000);
        tracker.add_data_transfer("first", "first", 1);
        clock.set(2_000);
        tracker.add_data_transfer("second", "second", 1);

        clock.set(5_000);
        tracker.update_data_transfer("first", &transfer_progress("first", TransferStatus::Done, true), None);
        clock.set(8_000);
        tracker.update_data_transfer("second", &transfer_progress("second", TransferStatus::Cancelled, true), None);

        assert_eq!(duration(task(&tracker, "first")), 4_000);
        assert_eq!(duration(task(&tracker, "second")), 6_000);
    }

    #[test]
    fn records_an_immediate_start_failure_as_a_terminal_duration() {
        let (mut tracker, clock) = tracker();
        clock.set(10_000);
        let begin =
            tracker.begin_data_transfer(&transfer_request("start-failure", &["users"]), "users", overlap_message);
        assert_eq!(begin, TransferBegin::Start);
        clock.set(10_025);

        // The runner's catch + finally (ET:603-617).
        tracker.fail_transfer_start("start-failure", "start failed".to_string());
        tracker.end_transfer_run("start-failure");

        let task = task(&tracker, "start-failure");
        assert_eq!(task.status, TaskStatus::Error);
        assert_eq!(duration(task), 25);
        assert_eq!(task.error_message.as_deref(), Some("start failed"));
    }

    #[test]
    fn freezes_an_overlapping_transfer_failure_without_starting_another_request() {
        let (mut tracker, clock) = tracker();
        let mut starts = 0;
        clock.set(100);
        if tracker.begin_data_transfer(&transfer_request("active", &["users"]), "active", overlap_message)
            == TransferBegin::Start
        {
            starts += 1;
        }
        clock.set(130);
        let overlapping =
            tracker.begin_data_transfer(&transfer_request("overlap", &["users"]), "overlap", overlap_message);
        if overlapping == TransferBegin::Start {
            starts += 1;
        }

        assert_eq!(overlapping, TransferBegin::Blocked);
        let task = task(&tracker, "overlap");
        assert_eq!(task.status, TaskStatus::Error);
        assert_eq!(duration(task), 0);
        assert_eq!(
            task.error_message.as_deref(),
            Some("Another data transfer is already running for target table(s): users")
        );
        assert_eq!(starts, 1);
    }

    #[test]
    fn allows_the_same_target_table_in_different_catalogs() {
        let (mut tracker, _clock) = tracker();
        let hive = TransferRequest { target_catalog: Some("hive".to_string()), ..transfer_request("hive", &["users"]) };
        let iceberg =
            TransferRequest { target_catalog: Some("iceberg".to_string()), ..transfer_request("iceberg", &["users"]) };

        assert_eq!(tracker.begin_data_transfer(&hive, "hive", overlap_message), TransferBegin::Start);
        assert_eq!(tracker.begin_data_transfer(&iceberg, "iceberg", overlap_message), TransferBegin::Start);
        assert_eq!(task(&tracker, "iceberg").status, TaskStatus::Running);
    }

    #[test]
    fn begin_again_while_running_is_already_running() {
        let (mut tracker, _clock) = tracker();
        let request = transfer_request("again", &["users"]);
        assert_eq!(tracker.begin_data_transfer(&request, "again", overlap_message), TransferBegin::Start);
        assert_eq!(tracker.begin_data_transfer(&request, "again", overlap_message), TransferBegin::AlreadyRunning);
        assert_eq!(tracker.tasks().len(), 1);
        tracker.end_transfer_run("again");
        assert_eq!(tracker.begin_data_transfer(&request, "again", overlap_message), TransferBegin::Start);
    }

    #[test]
    fn keeps_sql_file_backend_elapsed_time_unchanged() {
        let (mut tracker, _clock) = tracker();
        tracker.add_sql_file("sql", "script.sql", "/tmp/script.sql");

        tracker.update_sql_file(
            "sql",
            &SqlFileProgress {
                execution_id: "sql".to_string(),
                status: SqlFileStatus::Done,
                statement_index: 1,
                success_count: 1,
                failure_count: 0,
                affected_rows: 3,
                elapsed_ms: 1_234,
                statement_summary: "SELECT 1".to_string(),
                error: None,
                file_index: None,
                file_name: None,
            },
            None,
        );

        let task = task(&tracker, "sql");
        assert_eq!(task.elapsed_ms, Some(1_234));
        assert_eq!(task.started_at, None);
        assert_eq!(task.finished_at, None);
    }

    // ---- data transfer failure details (ETS:210-356) ----

    #[test]
    fn preserves_per_table_failures_after_the_terminal_summary_and_deduplicates_table_updates() {
        let (mut tracker, _clock) = tracker();
        let id = "failure-details";
        tracker.add_data_transfer(id, "users and orders", 2);

        tracker.update_data_transfer(id, &table_failure(id, "users", "permission denied"), None);
        tracker.update_data_transfer(id, &table_failure(id, "orders", "table missing"), None);
        tracker.update_data_transfer(id, &table_failure(id, "users", "permission denied by policy"), None);
        let summary = TransferProgress {
            table: String::new(),
            error: Some("2 table(s) failed: users, orders".to_string()),
            ..transfer_progress(id, TransferStatus::Error, true)
        };
        tracker.update_data_transfer(id, &summary, None);

        let task = task(&tracker, id);
        assert_eq!(task.error_message.as_deref(), Some("2 table(s) failed: users, orders"));
        assert_eq!(
            *task.transfer_failures,
            vec![
                DataTransferFailure {
                    table: "users".to_string(),
                    error: "permission denied by policy".to_string(),
                    truncated: false
                },
                DataTransferFailure {
                    table: "orders".to_string(),
                    error: "table missing".to_string(),
                    truncated: false
                },
            ]
        );
    }

    #[test]
    fn bounds_many_distinct_failures_and_deduplicates_retained_and_omitted_table_updates() {
        let (mut tracker, _clock) = tracker();
        let id = "many-failures";
        tracker.add_data_transfer(id, "many tables", 250);

        for index in 0..250 {
            tracker.update_data_transfer(
                id,
                &table_failure(id, &format!("table_{index}"), &format!("failure {index}")),
                None,
            );
        }

        assert_eq!(task(&tracker, id).transfer_failures.len(), MAX_TRANSFER_FAILURE_DETAILS);
        assert_eq!(task(&tracker, id).transfer_failures_omitted, 150);

        tracker.update_data_transfer(id, &table_failure(id, "table_150", "updated omitted failure"), None);
        tracker.update_data_transfer(id, &table_failure(id, "table_0", "updated retained failure"), None);

        let task = task(&tracker, id);
        assert_eq!(task.transfer_failures_omitted, 150);
        assert_eq!(
            task.transfer_failures[0],
            DataTransferFailure {
                table: "table_0".to_string(),
                error: "updated retained failure".to_string(),
                truncated: false
            }
        );
    }

    #[test]
    fn counts_omitted_failures_once_for_an_online_subscription() {
        let (mut tracker, _clock) = tracker();
        let id = "online-failures";
        tracker.add_data_transfer(id, "many tables", 250);

        for index in 0..250 {
            tracker.update_data_transfer(
                id,
                &table_failure(id, &format!("table_{index}"), &format!("failure {index}")),
                None,
            );
        }
        tracker.update_data_transfer(id, &transfer_progress(id, TransferStatus::Done, true), None);

        let task = task(&tracker, id);
        assert_eq!(task.transfer_failures.len(), MAX_TRANSFER_FAILURE_DETAILS);
        assert_eq!(task.transfer_failures_omitted, 150);
    }

    #[test]
    fn combines_pre_subscription_and_local_omissions_for_a_mid_transfer_subscription() {
        let (mut tracker, _clock) = tracker();
        let id = "mid-transfer-failures";
        tracker.add_data_transfer(id, "many tables", 250);

        for index in 12..250 {
            let replayed = (index == 249).then_some(12);
            tracker.update_data_transfer(
                id,
                &table_failure(id, &format!("table_{index}"), &format!("failure {index}")),
                replayed,
            );
        }
        tracker.update_data_transfer(id, &transfer_progress(id, TransferStatus::Done, true), None);

        let task = task(&tracker, id);
        assert_eq!(task.transfer_failures.len(), MAX_TRANSFER_FAILURE_DETAILS);
        assert_eq!(task.transfer_failures_omitted, 150);
    }

    #[test]
    fn combines_replay_and_local_omissions_for_a_delayed_subscription() {
        let (mut tracker, _clock) = tracker();
        let id = "delayed-failures";
        tracker.add_data_transfer(id, "many tables", 250);

        for index in 12..250 {
            tracker.update_data_transfer(
                id,
                &table_failure(id, &format!("table_{index}"), &format!("failure {index}")),
                None,
            );
        }
        tracker.update_data_transfer(id, &transfer_progress(id, TransferStatus::Done, true), Some(12));

        let task = task(&tracker, id);
        assert_eq!(task.transfer_failures.len(), MAX_TRANSFER_FAILURE_DETAILS);
        assert_eq!(task.transfer_failures_omitted, 150);
    }

    #[test]
    fn limits_individual_and_total_utf8_error_detail_bytes_without_splitting_characters() {
        let (mut tracker, _clock) = tracker();
        let id = "long-failures";
        tracker.add_data_transfer(id, "long errors", 40);
        let long_error = "错误🙂".repeat(4_000);

        for index in 0..40 {
            tracker.update_data_transfer(id, &table_failure(id, &format!("long_table_{index}"), &long_error), None);
        }

        let task = task(&tracker, id);
        let mut retained_bytes = 0;
        for failure in task.transfer_failures.iter() {
            assert!(failure.error.len() <= MAX_TRANSFER_FAILURE_ERROR_BYTES);
            // A whole-character prefix: no split 🙂 (`!endsWith("\ud83d")`; Rust strings are valid UTF-8).
            assert!(long_error.starts_with(&failure.error));
            assert!(failure.truncated);
            retained_bytes += failure.table.len() + failure.error.len();
        }
        assert!(retained_bytes <= MAX_TRANSFER_FAILURE_DETAIL_BYTES);
        assert!(task.transfer_failures_omitted > 0);
    }

    #[test]
    fn saturates_omitted_failure_counting_after_the_deduplication_cap() {
        let (mut tracker, _clock) = tracker();
        let id = "omitted-cap";
        tracker.add_data_transfer(id, "many tables", 4_197);

        for index in 0..MAX_TRANSFER_FAILURE_DETAILS + 4_097 {
            tracker.update_data_transfer(
                id,
                &table_failure(id, &format!("table_{index}"), &format!("failure {index}")),
                None,
            );
        }

        assert_eq!(task(&tracker, id).transfer_failures_omitted, 4_096);

        tracker.update_data_transfer(id, &table_failure(id, "table_4_196", "repeated omitted failure"), None);

        assert_eq!(task(&tracker, id).transfer_failures_omitted, 4_096);
    }

    // ---- SQL-file failure details (ETS:358-435) ----

    #[test]
    fn preserves_sql_file_failures_in_event_order_and_updates_duplicate_statements() {
        let (mut tracker, _clock) = tracker();
        let id = "sql-failures";
        tracker.add_sql_file(id, "migration.sql", "/tmp/migration.sql");

        tracker.update_sql_file(id, &sql_file_progress(id, 3), None);
        tracker.update_sql_file(id, &sql_file_progress(id, 7), None);
        tracker.update_sql_file(
            id,
            &SqlFileProgress { error: Some("updated failure 3".to_string()), ..sql_file_progress(id, 3) },
            None,
        );
        let done = SqlFileProgress {
            status: SqlFileStatus::Done,
            success_count: 5,
            failure_count: 2,
            error: None,
            ..sql_file_progress(id, 8)
        };
        tracker.update_sql_file(id, &done, None);

        let task = task(&tracker, id);
        assert_eq!(task.status, TaskStatus::Done);
        assert_eq!(
            *task.sql_file_failures,
            vec![sql_failure(3, "updated failure 3", None), sql_failure(7, "failure 7", None)]
        );
        assert_eq!(task.failure_count, 2);
    }

    #[test]
    fn retains_reliable_multi_file_context_for_equal_per_file_statement_indexes() {
        let (mut tracker, _clock) = tracker();
        let id = "multi-file-failures";
        tracker.add_sql_file(id, "first.sql (+1)", "/tmp/first.sql; /tmp/second.sql");

        let first = SqlFileFailureContext { file_index: Some(0), file_name: Some("first.sql".to_string()) };
        let second = SqlFileFailureContext { file_index: Some(1), file_name: Some("second.sql".to_string()) };
        tracker.update_sql_file(id, &sql_file_progress(id, 1), Some(&first));
        tracker.update_sql_file(id, &sql_file_progress(id, 1), Some(&second));

        assert_eq!(
            *task(&tracker, id).sql_file_failures,
            vec![
                sql_failure(1, "failure 1", Some((0, "first.sql"))),
                sql_failure(1, "failure 1", Some((1, "second.sql")))
            ]
        );
    }

    #[test]
    fn bounds_retained_sql_file_count_and_reports_omitted_without_double_counting_replays() {
        let (mut tracker, _clock) = tracker();
        let id = "many-sql-failures";
        tracker.add_sql_file(id, "migration.sql", "/tmp/migration.sql");

        for index in 1..=MAX_SQL_FILE_FAILURE_DETAILS + 2 {
            tracker.update_sql_file(id, &sql_file_progress(id, index), None);
        }
        tracker.update_sql_file(id, &sql_file_progress(id, MAX_SQL_FILE_FAILURE_DETAILS + 1), None);

        let task = task(&tracker, id);
        assert_eq!(task.sql_file_failures.len(), MAX_SQL_FILE_FAILURE_DETAILS);
        assert_eq!(task.sql_file_failures_omitted, 2);
    }

    #[test]
    fn bounds_utf8_summaries_errors_and_total_retained_bytes() {
        let (mut tracker, _clock) = tracker();
        let id = "long-sql-failures";
        tracker.add_sql_file(id, "migration.sql", "/tmp/migration.sql");
        let long_text = "错误🙂".repeat(4_000);

        for index in 1..=300 {
            let progress = SqlFileProgress {
                statement_summary: long_text.clone(),
                error: Some(long_text.clone()),
                ..sql_file_progress(id, index)
            };
            tracker.update_sql_file(id, &progress, None);
        }

        let task = task(&tracker, id);
        let mut retained_bytes = 0;
        for failure in task.sql_file_failures.iter() {
            assert!(failure.statement_summary.len() <= MAX_SQL_FILE_FAILURE_SUMMARY_BYTES);
            assert!(failure.error.len() <= MAX_SQL_FILE_FAILURE_ERROR_BYTES);
            assert!(long_text.starts_with(&failure.statement_summary));
            assert!(long_text.starts_with(&failure.error));
            assert!(failure.truncated);
            retained_bytes += failure.statement_summary.len()
                + failure.error.len()
                + failure.file_name.as_deref().map_or(0, str::len);
        }
        assert!(retained_bytes <= MAX_SQL_FILE_FAILURE_DETAIL_BYTES);
        assert!(task.sql_file_failures_omitted > 0);
    }

    #[test]
    fn starts_a_replacement_execution_with_an_empty_failure_list() {
        let (mut tracker, _clock) = tracker();
        tracker.add_sql_file("other-before", "other.sql", "/tmp/other.sql");
        tracker.add_sql_file("reused-id", "first.sql", "/tmp/first.sql");
        tracker.add_sql_file("other-after", "other.sql", "/tmp/other.sql");
        tracker.update_sql_file("reused-id", &sql_file_progress("reused-id", 1), None);
        assert_eq!(task(&tracker, "reused-id").sql_file_failures.len(), 1);

        tracker.add_sql_file("reused-id", "second.sql", "/tmp/second.sql");

        let replacement = task(&tracker, "reused-id");
        assert!(replacement.sql_file_failures.is_empty());
        assert_eq!(replacement.sql_file_failures_omitted, 0);
        assert_eq!(replacement.label, "second.sql");
        // Map.set keeps the key's position.
        let ids: Vec<&str> = tracker.tasks().iter().map(|task| task.id.as_str()).collect();
        assert_eq!(ids, ["other-before", "reused-id", "other-after"]);
    }

    // ---- formatDataTransferDuration (ETS:437-450) ----

    #[test]
    fn formats_millisecond_second_minute_and_hour_boundaries() {
        // NaN has no i64 form; Vue maps it to 0, as any negative count here.
        assert_eq!(format_elapsed_ms(i64::MIN), "0 ms");
        assert_eq!(format_elapsed_ms(-1), "0 ms");
        assert_eq!(format_elapsed_ms(999), "999 ms");
        assert_eq!(format_elapsed_ms(1_000), "1.0 s");
        assert_eq!(format_elapsed_ms(59_999), "59.9 s");
        assert_eq!(format_elapsed_ms(60_000), "1m 0s");
        assert_eq!(format_elapsed_ms(60_999), "1m 0s");
        assert_eq!(format_elapsed_ms(3_599_999), "59m 59s");
        assert_eq!(format_elapsed_ms(3_600_000), "1h 0m 0s");
        assert_eq!(format_elapsed_ms(3_661_000), "1h 1m 1s");
    }

    // ---- failure detail copy text (EPS:87-96) ----

    #[test]
    fn formats_a_data_transfer_failure_from_its_authoritative_fields() {
        let failure = DataTransferFailure {
            table: "users".to_string(),
            error: "permission denied".to_string(),
            truncated: false,
        };
        assert_eq!(data_transfer_failure_copy_text(&failure), "users\npermission denied");
    }

    #[test]
    fn includes_available_sql_context_without_adding_lines_for_missing_fields() {
        let failure = SqlFileFailure {
            statement_index: 2,
            statement_summary: String::new(),
            error: "raw error".to_string(),
            file_index: None,
            file_name: Some("batch.sql".to_string()),
            truncated: false,
        };
        assert_eq!(sql_file_failure_copy_text(&failure, "syntax error"), "#2 batch.sql\nsyntax error");
    }

    // ---- Review Focus 1: cancel racing completion ----

    #[test]
    fn cancel_route_is_none_for_finished_tasks() {
        let (mut tracker, _clock) = tracker();
        for (id, status) in
            [("done", ExportStatus::Done), ("error", ExportStatus::Error), ("cancelled", ExportStatus::Cancelled)]
        {
            tracker.add_table_export("users", "csv", "/tmp/users.csv", Some(id.to_string()));
            assert_eq!(tracker.cancel_route(id), Some(CancelRoute::TableExport));
            tracker.update_table_export(id, &table_export_progress(id, status));
            assert_eq!(tracker.cancel_route(id), None, "{id}");
        }

        tracker.add_database_export("db", "app", "/tmp/app.sql", DatabaseExportSource::Manual);
        tracker.set_custom_cancel("db", true);
        tracker.update_database_export("db", &database_export_progress("db", ExportStatus::Done), None);
        assert_eq!(tracker.cancel_route("db"), None);

        tracker.add_data_transfer("transfer", "users", 1);
        tracker.update_data_transfer("transfer", &transfer_progress("transfer", TransferStatus::Done, true), None);
        assert_eq!(tracker.cancel_route("transfer"), None);

        assert_eq!(tracker.cancel_route("unknown"), None);
    }

    #[test]
    fn cancelling_then_done_ends_done() {
        let (mut tracker, clock) = tracker();
        tracker.add_database_export("db", "app", "/tmp/app.sql", DatabaseExportSource::Manual);
        tracker.mark_database_export_cancelling("db");
        assert_eq!(task(&tracker, "db").status, TaskStatus::Cancelling);
        assert!(!task(&tracker, "db").preparing);

        clock.set(500);
        tracker.update_database_export("db", &database_export_progress("db", ExportStatus::Done), None);
        assert_eq!(task(&tracker, "db").status, TaskStatus::Done);
        assert_eq!(task(&tracker, "db").finished_at, Some(500));
        assert_eq!(tracker.cancel_route("db"), None);

        // A late cancel click or a failed cancel's restore changes nothing.
        tracker.mark_database_export_cancelling("db");
        tracker.restore_database_export_running("db");
        assert_eq!(task(&tracker, "db").status, TaskStatus::Done);
    }

    #[test]
    fn running_after_cancelling_stays_cancelling() {
        let (mut tracker, _clock) = tracker();
        tracker.add_database_export("db", "app", "/tmp/app.sql", DatabaseExportSource::Scheduled);
        tracker.mark_database_export_cancelling("db");

        tracker.update_database_export("db", &database_export_progress("db", ExportStatus::Running), Some(42.6));
        let task_now = task(&tracker, "db");
        assert_eq!(task_now.status, TaskStatus::Cancelling);
        assert_eq!(task_now.overall_percent, Some(43));
        assert_eq!(task_now.finished_at, None);

        // ET:642 only holds back `Running`; `Writing` and terminal states pass through.
        tracker.update_database_export("db", &database_export_progress("db", ExportStatus::Cancelled), None);
        assert_eq!(task(&tracker, "db").status, TaskStatus::Cancelled);
    }

    #[test]
    fn mark_cancelling_ignores_terminal_tasks() {
        let (mut tracker, _clock) = tracker();
        for (id, status, expected) in [
            ("done", ExportStatus::Done, TaskStatus::Done),
            ("error", ExportStatus::Error, TaskStatus::Error),
            ("cancelled", ExportStatus::Cancelled, TaskStatus::Cancelled),
        ] {
            tracker.add_database_export(id, "app", "/tmp/app.sql", DatabaseExportSource::Manual);
            tracker.update_database_export(id, &database_export_progress(id, status), None);
            tracker.mark_database_export_cancelling(id);
            assert_eq!(task(&tracker, id).status, expected, "{id}");
        }

        // Only database exports enter `Cancelling` (ET:654).
        tracker.add_table_export("users", "csv", "/tmp/users.csv", Some("table".to_string()));
        tracker.mark_database_export_cancelling("table");
        assert_eq!(task(&tracker, "table").status, TaskStatus::Running);

        // A failed cancel restores a still-running export (ET:659-662).
        tracker.add_database_export("live", "app", "/tmp/app.sql", DatabaseExportSource::Manual);
        tracker.mark_database_export_cancelling("live");
        tracker.restore_database_export_running("live");
        assert_eq!(task(&tracker, "live").status, TaskStatus::Running);
    }

    // ---- Review Focus 2: two exports of the same file ----

    #[test]
    fn same_file_path_tasks_stay_separate() {
        let (mut tracker, _clock) = tracker();
        let first = tracker.add_table_export("users", "csv", "/tmp/users.csv", None);
        let second = tracker.add_table_export("users", "csv", "/tmp/users.csv", None);

        assert_ne!(first, second);
        assert_eq!(tracker.tasks().len(), 2);

        tracker.set_custom_cancel(&first, true);
        assert_eq!(tracker.cancel_route(&first), Some(CancelRoute::Handler));
        assert_eq!(tracker.cancel_route(&second), Some(CancelRoute::TableExport));

        tracker.update_table_export(&first, &table_export_progress(&first, ExportStatus::Cancelled));
        assert_eq!(task(&tracker, &first).status, TaskStatus::Cancelled);
        assert_eq!(task(&tracker, &second).status, TaskStatus::Running);
        assert_eq!(tracker.cancel_route(&first), None);
        assert_eq!(tracker.cancel_route(&second), Some(CancelRoute::TableExport));
    }

    #[test]
    fn cancel_routes_by_kind_and_custom_handler_wins() {
        let (mut tracker, _clock) = tracker();
        tracker.add_table_export("users", "csv", "/tmp/users.csv", Some("table".to_string()));
        tracker.add_database_export("db", "app", "/tmp/app.sql", DatabaseExportSource::Manual);
        tracker.add_sql_file("sql", "script.sql", "/tmp/script.sql");
        tracker.add_data_transfer("transfer", "users", 1);
        tracker.add_multi_db_execution("multi", "batch", true);
        tracker.add_compare(TaskKind::SchemaDiff, "diff", "a vs b", true);
        tracker.add_compare(TaskKind::DataCompare, "compare", "a vs b", false);

        assert_eq!(tracker.cancel_route("table"), Some(CancelRoute::TableExport));
        assert_eq!(tracker.cancel_route("db"), Some(CancelRoute::DatabaseExport));
        assert_eq!(tracker.cancel_route("sql"), Some(CancelRoute::SqlFile));
        assert_eq!(tracker.cancel_route("transfer"), Some(CancelRoute::Transfer));
        // ET:774-775: anything else falls through to the table-export cancel.
        assert_eq!(tracker.cancel_route("multi"), Some(CancelRoute::TableExport));
        assert_eq!(tracker.cancel_route("diff"), None);
        assert_eq!(tracker.cancel_route("compare"), None);

        tracker.set_custom_cancel("db", true);
        tracker.set_custom_cancel("multi", true);
        tracker.set_custom_cancel("diff", true);
        assert_eq!(tracker.cancel_route("db"), Some(CancelRoute::Handler));
        assert_eq!(tracker.cancel_route("multi"), Some(CancelRoute::Handler));
        // `canCancel === false` is checked before the handler (ET:763).
        assert_eq!(tracker.cancel_route("diff"), None);

        tracker.set_custom_cancel("db", false);
        assert_eq!(tracker.cancel_route("db"), Some(CancelRoute::DatabaseExport));
    }

    #[test]
    fn active_failed_and_finished_counts() {
        let (mut tracker, _clock) = tracker();
        assert_eq!((tracker.active_count(), tracker.failed_count(), tracker.finished_count()), (0, 0, 0));

        tracker.add_table_export("a", "csv", "/tmp/a.csv", Some("running".to_string()));
        tracker.add_table_export("b", "csv", "/tmp/b.csv", Some("writing".to_string()));
        tracker.update_table_export("writing", &table_export_progress("writing", ExportStatus::Writing));
        tracker.add_database_export("cancelling", "app", "/tmp/app.sql", DatabaseExportSource::Manual);
        tracker.mark_database_export_cancelling("cancelling");
        tracker.add_table_export("c", "csv", "/tmp/c.csv", Some("done".to_string()));
        tracker.update_table_export("done", &table_export_progress("done", ExportStatus::Done));
        tracker.add_table_export("d", "csv", "/tmp/d.csv", Some("error".to_string()));
        tracker.update_table_export("error", &table_export_progress("error", ExportStatus::Error));
        tracker.add_sql_file("sql-error", "script.sql", "/tmp/script.sql");
        tracker.update_sql_file(
            "sql-error",
            &SqlFileProgress { status: SqlFileStatus::Error, ..sql_file_progress("sql-error", 1) },
            None,
        );
        tracker.add_compare(TaskKind::DataCompare, "cancelled", "a vs b", false);
        tracker.update_compare("cancelled", TaskStatus::Cancelled, CompareProgress::default(), None);

        assert_eq!(tracker.active_count(), 3);
        assert_eq!(tracker.failed_count(), 2);
        assert_eq!(tracker.finished_count(), 4);
    }

    #[test]
    fn remove_reports_finished_only() {
        let (mut tracker, _clock) = tracker();
        tracker.add_data_transfer("running", "users", 1);
        tracker.add_data_transfer("done", "orders", 1);
        tracker.update_data_transfer("done", &transfer_progress("done", TransferStatus::Done, true), None);

        assert!(!tracker.remove("running"));
        assert!(tracker.task("running").is_none());
        assert!(tracker.remove("done"));
        assert!(tracker.task("done").is_none());
        assert!(!tracker.remove("unknown"));
        assert!(tracker.tasks().is_empty());
    }

    #[test]
    fn clear_finished_keeps_active_in_order() {
        let (mut tracker, _clock) = tracker();
        for id in ["a", "b", "c", "d", "e"] {
            tracker.add_table_export(id, "csv", "/tmp/x.csv", Some(id.to_string()));
        }
        tracker.update_table_export("b", &table_export_progress("b", ExportStatus::Done));
        tracker.update_table_export("d", &table_export_progress("d", ExportStatus::Error));
        tracker.update_table_export("e", &table_export_progress("e", ExportStatus::Cancelled));
        tracker.set_custom_cancel("b", true);

        assert_eq!(tracker.clear_finished(), ["b", "d", "e"]);
        let ids: Vec<&str> = tracker.tasks().iter().map(|task| task.id.as_str()).collect();
        assert_eq!(ids, ["a", "c"]);
        assert_eq!(tracker.finished_count(), 0);

        // A re-added id does not inherit the removed task's handler.
        tracker.add_table_export("b", "csv", "/tmp/x.csv", Some("b".to_string()));
        assert_eq!(tracker.cancel_route("b"), Some(CancelRoute::TableExport));
    }
}
