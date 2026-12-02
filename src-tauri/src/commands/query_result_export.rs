use std::sync::Arc;

use tauri::{AppHandle, Emitter, State};

use crate::commands::connection::AppState;

pub use dbx_app::export::{QueryResultExportRequest, TableExportProgress};

fn emit_progress(app: &AppHandle, progress: TableExportProgress) {
    let _ = app.emit(dbx_app::export::QUERY_RESULT_EXPORT_PROGRESS_EVENT, progress);
}

#[tauri::command]
pub async fn start_query_result_export(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    request: QueryResultExportRequest,
) -> Result<(), String> {
    dbx_app::export::start_query_result_export(state.inner().clone(), request, move |progress| {
        emit_progress(&app, progress)
    })
}

#[tauri::command]
pub async fn cancel_query_result_export(
    state: State<'_, Arc<AppState>>,
    export_id: String,
    execution_id: Option<String>,
) -> Result<(), String> {
    dbx_app::export::cancel_query_result_export(&state, &export_id, execution_id.as_deref()).await;
    Ok(())
}
