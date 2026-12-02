use std::sync::Arc;

use tauri::{AppHandle, Emitter, State};

use crate::commands::connection::AppState;
use dbx_app::table_import::TABLE_IMPORT_PROGRESS_EVENT;

// Re-export types for backward compatibility
pub use dbx_app::table_import::{
    TableImportPreview, TableImportPreviewRequest, TableImportProgress, TableImportRequest, TableImportSummary,
};

#[tauri::command]
pub async fn preview_table_import_file(request: TableImportPreviewRequest) -> Result<TableImportPreview, String> {
    dbx_app::table_import::preview_table_import_file(request).await
}

#[tauri::command]
pub async fn import_table_file(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    request: TableImportRequest,
) -> Result<TableImportSummary, String> {
    dbx_app::table_import::import_table_file(state.inner(), request, move |progress: TableImportProgress| {
        let _ = app.emit(TABLE_IMPORT_PROGRESS_EVENT, progress);
    })
    .await
}

#[tauri::command]
pub async fn cancel_table_import(import_id: String) -> Result<bool, String> {
    Ok(dbx_app::table_import::cancel_table_import(&import_id).await)
}
