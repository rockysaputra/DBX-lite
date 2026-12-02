use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};

use crate::commands::connection::AppState;

pub use dbx_app::export::{TableExportProgress, TableExportRequest};

fn emit_progress(app: &AppHandle, progress: TableExportProgress) {
    let _ = app.emit(dbx_app::export::TABLE_EXPORT_PROGRESS_EVENT, progress);
}

#[tauri::command]
pub async fn start_table_export(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    request: TableExportRequest,
) -> Result<(), String> {
    dbx_app::export::start_table_export(state.inner().clone(), request, move |progress| emit_progress(&app, progress));
    Ok(())
}

#[tauri::command]
pub async fn cancel_table_export(export_id: String) -> Result<(), String> {
    dbx_app::export::cancel_table_export(&export_id).await;
    Ok(())
}
