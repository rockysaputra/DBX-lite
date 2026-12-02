//! Database (SQL dump) export, moved out of the Tauri command file `database_export.rs` so the
//! GPUI app runs the same code. The Tauri commands call these functions and emit
//! [`DATABASE_EXPORT_PROGRESS_EVENT`] from the progress callback with the same payload
//! ([`ExportProgress`]).
//!
//! Also holds the Rust port of the Vue snapshot helpers
//! (`apps/desktop/src/lib/export/databaseExport.ts:119-121` `shouldUseDatabaseBackupSnapshot` and
//! `:138-153` `runWithDatabaseBackupSnapshot`).
//!
//! Threading: [`start_database_export`] must be called inside a tokio runtime (a Tauri command, or
//! `services::runtime()` in GPUI). It returns at once; the export runs on the blocking pool through
//! `dbx_core::export_runtime::spawn_export_task`, and progress arrives through the callback on that
//! task.

use std::future::Future;
use std::path::Path;
use std::sync::Arc;

use dbx_core::connection::AppState;
use dbx_core::models::connection::DatabaseType;

pub use dbx_core::database_export::{DatabaseBackupSnapshot, DatabaseExportRequest, ExportProgress, ExportStatus};

/// The event the Tauri command emits database export progress on.
pub const DATABASE_EXPORT_PROGRESS_EVENT: &str = "database-export-progress";

/// `export_database_sql`: writes the database dump to `request.file_path`. Returns at once; must be
/// called inside a tokio runtime (same contract as `export::start_table_export`).
///
/// Every failure of the core export ends in one synthesized `Error` event, sent after the export's
/// client session pool is closed. The cancel flag of `request.export_id` is cleared last.
///
/// Contract: cancel only via [`cancel_database_export`]; never abort or drop the spawned task.
pub fn start_database_export(
    state: Arc<AppState>,
    request: DatabaseExportRequest,
    progress: impl Fn(ExportProgress) + Send + Sync + 'static,
) {
    let export_id = request.export_id.clone();

    // Exports interleave async fetches with synchronous row formatting and
    // buffered disk writes; run them off the async workers (see spawn_export_task).
    dbx_core::export_runtime::spawn_export_task(async move {
        let result = dbx_core::database_export::export_database_sql_core(&state, &request, &progress).await;

        let client_session_id = dbx_core::database_export::database_export_client_session_id(&export_id);
        let _ =
            state.close_client_session_pool(&request.connection_id, Some(&request.database), &client_session_id).await;

        if let Err(e) = result {
            progress(ExportProgress {
                export_id: export_id.clone(),
                current_object: String::new(),
                object_index: 0,
                total_objects: 0,
                rows_exported: 0,
                total_rows: None,
                status: ExportStatus::Error,
                error: Some(e),
                preparing: false,
                error_count: 0,
                error_summary: None,
            });
        }

        dbx_core::database_export::clear_export_cancelled(&export_id).await;
    });
}

/// `runDatabaseExportUntilTerminal` (`databaseExport.ts:123-136`): starts the export and resolves
/// with its first terminal event. `progress` sees every event first, the terminal one included.
/// `Done` and `Cancelled` give `Ok(terminal)`; `Error` gives `Err(error)`, or `Err("Export
/// failed")` when the event carries no message (`progress.error || "Export failed"`).
///
/// Must be awaited inside a tokio runtime (it calls [`start_database_export`]). The export runs
/// in its own spawned task, so dropping this future never stops it; cancel through
/// [`cancel_database_export`]. An export task that ends without a terminal event (Vue would wait
/// forever) gives `Err("Export failed")`.
pub async fn run_database_export_until_terminal(
    state: Arc<AppState>,
    request: DatabaseExportRequest,
    progress: impl Fn(ExportProgress) + Send + Sync + 'static,
) -> Result<ExportProgress, String> {
    let (sender, mut events) = tokio::sync::mpsc::unbounded_channel();
    start_database_export(state, request, move |event| {
        let _ = sender.send(event);
    });
    while let Some(event) = events.recv().await {
        let status = event.status.clone();
        let error = event.error.clone();
        progress(event.clone());
        match status {
            ExportStatus::Done | ExportStatus::Cancelled => return Ok(event),
            ExportStatus::Error => {
                return Err(error.filter(|message| !message.is_empty()).unwrap_or_else(|| EXPORT_FAILED.to_string()))
            }
            ExportStatus::Running | ExportStatus::Writing => {}
        }
    }
    Err(EXPORT_FAILED.to_string())
}

/// `new Error(progress.error || "Export failed")` (`databaseExport.ts:131`).
const EXPORT_FAILED: &str = "Export failed";

/// `cancel_database_export`: sets the export's cancel flag.
pub async fn cancel_database_export(export_id: &str) {
    dbx_core::database_export::set_export_cancelled(export_id).await;
}

/// `clear_database_export_cancellation`.
pub async fn clear_database_export_cancellation(export_id: &str) {
    dbx_core::database_export::clear_export_cancelled(export_id).await;
}

/// `begin_database_backup_snapshot`: opens the consistent-snapshot transaction.
pub async fn begin_database_backup_snapshot(
    state: &AppState,
    connection_id: &str,
    database: &str,
    export_id: Option<&str>,
) -> Result<DatabaseBackupSnapshot, String> {
    dbx_core::database_export::begin_database_backup_snapshot_core_for_export(state, connection_id, database, export_id)
        .await
}

/// `api.rollbackManualTransaction(snapshot.sessionId)`.
pub async fn end_database_backup_snapshot(state: &AppState, session_id: &str) -> Result<(), String> {
    dbx_core::query::rollback_manual_transaction(state, session_id).await.map(|_| ())
}

/// `shouldUseDatabaseBackupSnapshot` for a desktop runtime: data included and MySQL or Postgres
/// (`databaseExport.ts:119-121`).
pub fn should_use_database_backup_snapshot(db_type: Option<DatabaseType>, include_data: bool) -> bool {
    include_data && matches!(db_type, Some(DatabaseType::Mysql | DatabaseType::Postgres))
}

/// `DatabaseBackupSnapshotOptions`.
#[derive(Clone, Debug)]
pub struct BackupSnapshotOptions {
    pub connection_id: String,
    pub database: String,
    pub enabled: bool,
}

/// `runWithDatabaseBackupSnapshot` (`databaseExport.ts:138-153`): an operation error wins and
/// swallows a cleanup error; after success a cleanup error is returned when
/// `propagate_cleanup_error(&result)` is true.
///
/// The snapshot is opened without an export id, as in Vue (`api.beginDatabaseBackupSnapshot(
/// options.connectionId, options.database)`).
///
/// Contract: drive the future to completion on `services::runtime()`. The snapshot rollback runs
/// only after the operation finishes, so dropping the future leaves the snapshot transaction open.
/// Cancel the export via [`cancel_database_export`], never by dropping this future.
pub async fn run_with_database_backup_snapshot<T, Fut>(
    state: &AppState,
    options: BackupSnapshotOptions,
    operation: impl FnOnce(Option<String>) -> Fut,
    propagate_cleanup_error: impl FnOnce(&T) -> bool,
) -> Result<T, String>
where
    Fut: Future<Output = Result<T, String>>,
{
    let BackupSnapshotOptions { connection_id, database, enabled } = options;
    run_with_snapshot_using(
        enabled,
        || async move { begin_database_backup_snapshot(state, &connection_id, &database, None).await },
        |session_id: String| async move { end_database_backup_snapshot(state, &session_id).await },
        operation,
        propagate_cleanup_error,
    )
    .await
}

/// The body of [`run_with_database_backup_snapshot`], with the begin and end steps as closures so it
/// can be tested without a server.
async fn run_with_snapshot_using<T, Fut, Begin, BeginFut, End, EndFut>(
    enabled: bool,
    begin: Begin,
    end: End,
    operation: impl FnOnce(Option<String>) -> Fut,
    propagate_cleanup_error: impl FnOnce(&T) -> bool,
) -> Result<T, String>
where
    Fut: Future<Output = Result<T, String>>,
    Begin: FnOnce() -> BeginFut,
    BeginFut: Future<Output = Result<DatabaseBackupSnapshot, String>>,
    End: FnOnce(String) -> EndFut,
    EndFut: Future<Output = Result<(), String>>,
{
    if !enabled {
        return operation(None).await;
    }

    let snapshot = begin().await?;
    let result = operation(Some(snapshot.session_id.clone())).await;
    // The `finally` block: the rollback always runs once the snapshot is open.
    let cleanup = end(snapshot.session_id).await;
    match (result, cleanup) {
        (Ok(value), Err(cleanup_error)) if propagate_cleanup_error(&value) => Err(cleanup_error),
        (result, _) => result,
    }
}

/// `database_export_destination_needs_confirmation`: whether a scheduled backup destination must
/// be explicitly selected again before DBX can replace a legacy macOS filesystem identity.
pub async fn destination_needs_confirmation(state: &AppState, directory: &Path) -> Result<bool, String> {
    dbx_core::database_export::export_destination_identity_needs_confirmation(state, directory).await
}

/// `record_database_export_destination`: records a scheduled backup destination's filesystem
/// identity as soon as the schedule is saved (see `record_export_destination_identity`).
pub async fn record_destination(state: &AppState, directory: &Path) -> Result<(), String> {
    dbx_core::database_export::record_export_destination_identity(state, directory).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;

    fn snapshot(session_id: &str) -> DatabaseBackupSnapshot {
        DatabaseBackupSnapshot { session_id: session_id.to_string(), schemas: Vec::new() }
    }

    #[tokio::test]
    async fn snapshot_disabled_runs_operation_without_session() {
        let begun = AtomicBool::new(false);
        let ended = AtomicBool::new(false);
        let received = Mutex::new(Some(Some("unset".to_string())));

        let result = run_with_snapshot_using(
            false,
            || async {
                begun.store(true, Ordering::SeqCst);
                Ok(snapshot("s1"))
            },
            |_session_id: String| async {
                ended.store(true, Ordering::SeqCst);
                Ok(())
            },
            |session_id| {
                *received.lock().unwrap() = Some(session_id);
                async { Ok::<_, String>(7) }
            },
            |_: &i32| true,
        )
        .await;

        assert_eq!(result, Ok(7));
        assert_eq!(*received.lock().unwrap(), Some(None));
        assert!(!begun.load(Ordering::SeqCst));
        assert!(!ended.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn snapshot_cleanup_error_propagates_after_success() {
        let ended_with = Mutex::new(None);
        let result = run_with_snapshot_using(
            true,
            || async { Ok(snapshot("s1")) },
            |session_id: String| {
                *ended_with.lock().unwrap() = Some(session_id);
                async { Err("rollback failed".to_string()) }
            },
            |session_id| async move {
                assert_eq!(session_id.as_deref(), Some("s1"));
                Ok::<_, String>("done")
            },
            |_| true,
        )
        .await;

        assert_eq!(result, Err("rollback failed".to_string()));
        assert_eq!(ended_with.lock().unwrap().as_deref(), Some("s1"));
    }

    #[tokio::test]
    async fn snapshot_cleanup_error_is_swallowed_after_failure() {
        let ended = AtomicBool::new(false);
        let result = run_with_snapshot_using(
            true,
            || async { Ok(snapshot("s1")) },
            |_session_id: String| async {
                ended.store(true, Ordering::SeqCst);
                Err("rollback failed".to_string())
            },
            |_session_id| async { Err::<i32, _>("export failed".to_string()) },
            |_| true,
        )
        .await;

        assert_eq!(result, Err("export failed".to_string()));
        assert!(ended.load(Ordering::SeqCst), "the rollback still runs after a failed operation");
    }

    #[tokio::test]
    async fn snapshot_cleanup_error_ignored_when_propagate_false() {
        let propagate_saw = Mutex::new(None);
        let result = run_with_snapshot_using(
            true,
            || async { Ok(snapshot("s1")) },
            |_session_id: String| async { Err("rollback failed".to_string()) },
            |_session_id| async { Ok::<_, String>(3) },
            |value: &i32| {
                *propagate_saw.lock().unwrap() = Some(*value);
                false
            },
        )
        .await;

        assert_eq!(result, Ok(3));
        assert_eq!(*propagate_saw.lock().unwrap(), Some(3));
    }

    #[tokio::test]
    async fn snapshot_begin_error_skips_operation_and_rollback() {
        let ran = AtomicBool::new(false);
        let ended = AtomicBool::new(false);
        let result = run_with_snapshot_using(
            true,
            || async { Err("begin failed".to_string()) },
            |_session_id: String| async {
                ended.store(true, Ordering::SeqCst);
                Ok(())
            },
            |_session_id| {
                ran.store(true, Ordering::SeqCst);
                async { Ok::<_, String>(1) }
            },
            |_| true,
        )
        .await;

        assert_eq!(result, Err("begin failed".to_string()));
        assert!(!ran.load(Ordering::SeqCst));
        assert!(!ended.load(Ordering::SeqCst));
    }

    #[test]
    fn should_use_snapshot_only_for_mysql_and_postgres_with_data() {
        assert!(should_use_database_backup_snapshot(Some(DatabaseType::Mysql), true));
        assert!(should_use_database_backup_snapshot(Some(DatabaseType::Postgres), true));
        assert!(!should_use_database_backup_snapshot(Some(DatabaseType::Sqlite), true));
        assert!(!should_use_database_backup_snapshot(Some(DatabaseType::Postgres), false));
        assert!(!should_use_database_backup_snapshot(Some(DatabaseType::Mysql), false));
        assert!(!should_use_database_backup_snapshot(None, true));
    }
}
