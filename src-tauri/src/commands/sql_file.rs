//! Thin Tauri wrappers over `dbx_app::sql_file_exec`. Event name, payloads and
//! error strings are unchanged.

use std::sync::Arc;

use tauri::{AppHandle, Emitter, State};

use crate::commands::connection::AppState;
use dbx_app::sql_file_exec::SQL_FILE_PROGRESS_EVENT;

pub use dbx_app::sql_file_exec::{SqlFilePreview, SqlFileRequest};

#[tauri::command]
pub async fn inspect_sql_file_tables(
    file_path: String,
) -> Result<Vec<dbx_core::sql_file_import::SqlFileTable>, String> {
    dbx_app::sql_file_exec::inspect_sql_file_tables(std::path::Path::new(&file_path)).await
}

#[tauri::command]
pub async fn preview_sql_file(file_path: String) -> Result<SqlFilePreview, String> {
    dbx_app::sql_file_exec::preview_sql_file(file_path).await
}

#[tauri::command]
pub async fn execute_sql_file(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    request: SqlFileRequest,
) -> Result<(), String> {
    execute_sql_files(app, state, request.clone(), vec![request.file_path.clone()]).await
}

#[tauri::command]
pub async fn execute_sql_files(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    request: SqlFileRequest,
    file_paths: Vec<String>,
) -> Result<(), String> {
    dbx_app::sql_file_exec::execute_sql_files(state.inner(), request, file_paths, move |p| {
        let _ = app.emit(SQL_FILE_PROGRESS_EVENT, p);
    })
    .await
}

#[tauri::command]
pub async fn cancel_sql_file_execution(execution_id: String) -> Result<bool, String> {
    Ok(dbx_app::sql_file_exec::cancel_sql_file_execution(&execution_id).await)
}
