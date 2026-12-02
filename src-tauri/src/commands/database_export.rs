use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};

use crate::commands::connection::AppState;

// The brief keeps the full re-export; `ExportStatus` has no user left in `src-tauri`.
#[allow(unused_imports)]
pub use dbx_app::database_export::{DatabaseBackupSnapshot, DatabaseExportRequest, ExportProgress, ExportStatus};

#[tauri::command]
pub async fn begin_database_backup_snapshot(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
    export_id: Option<String>,
) -> Result<DatabaseBackupSnapshot, String> {
    dbx_app::database_export::begin_database_backup_snapshot(&state, &connection_id, &database, export_id.as_deref())
        .await
}

#[tauri::command]
pub async fn export_database_sql(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    request: DatabaseExportRequest,
) -> Result<(), String> {
    dbx_app::database_export::start_database_export(state.inner().clone(), request, move |progress: ExportProgress| {
        let _ = app.emit(dbx_app::database_export::DATABASE_EXPORT_PROGRESS_EVENT, progress);
    });
    Ok(())
}

#[tauri::command]
pub async fn cancel_database_export(export_id: String) -> Result<(), String> {
    dbx_app::database_export::cancel_database_export(&export_id).await;
    Ok(())
}

#[tauri::command]
pub async fn clear_database_export_cancellation(export_id: String) -> Result<(), String> {
    dbx_app::database_export::clear_database_export_cancellation(&export_id).await;
    Ok(())
}

/// Returns whether a scheduled backup destination must be explicitly selected
/// again before DBX can replace a legacy macOS filesystem identity.
#[tauri::command]
pub async fn database_export_destination_needs_confirmation(
    state: State<'_, Arc<AppState>>,
    directory: String,
) -> Result<bool, String> {
    dbx_app::database_export::destination_needs_confirmation(&state, std::path::Path::new(&directory)).await
}

/// Records a scheduled backup destination's filesystem identity as soon as
/// the schedule is saved, not just after its first successful export. See
/// `record_export_destination_identity` for why this eager recording is
/// needed. Called from the schedule editor when a schedule is created or
/// edited (`apps/desktop/src/components/backup/ScheduledDatabaseBackupSettings.vue`).
#[tauri::command]
pub async fn record_database_export_destination(
    state: State<'_, Arc<AppState>>,
    directory: String,
) -> Result<(), String> {
    dbx_app::database_export::record_destination(&state, std::path::Path::new(&directory)).await
}
