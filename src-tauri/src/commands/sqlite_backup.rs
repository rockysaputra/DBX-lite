use std::sync::Arc;

use tauri::State;

use dbx_core::connection::AppState;

#[tauri::command]
pub async fn backup_sqlite_database(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    destination_path: String,
) -> Result<(), String> {
    dbx_app::sqlite_backup::backup_sqlite_database(&state, &connection_id, destination_path).await
}

#[tauri::command]
pub async fn restore_sqlite_database(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    source_path: String,
) -> Result<(), String> {
    dbx_app::sqlite_backup::restore_sqlite_database(&state, &connection_id, &source_path).await
}
