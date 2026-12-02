use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};

use crate::commands::connection::AppState;
use dbx_app::transfer::TRANSFER_PROGRESS_EVENT;

// Re-export types and functions used by other modules
#[allow(unused_imports)]
pub use dbx_core::transfer::{
    get_db_type, TransferOwnershipPreview, TransferProgress, TransferRequest, TransferStatus,
};

#[tauri::command]
pub async fn start_transfer(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    request: TransferRequest,
) -> Result<(), String> {
    dbx_app::transfer::start_transfer(state.inner().clone(), request, move |progress: TransferProgress| {
        let _ = app.emit(TRANSFER_PROGRESS_EVENT, progress);
    })
    .await
    .map_err(dbx_app::transfer::tauri_start_error)
}

#[tauri::command]
pub async fn preview_transfer_ownership(
    state: State<'_, Arc<AppState>>,
    request: TransferRequest,
) -> Result<TransferOwnershipPreview, String> {
    dbx_app::transfer::preview_transfer_ownership(state.inner().clone(), request).await
}

#[tauri::command]
pub async fn cancel_transfer(transfer_id: String) -> Result<(), String> {
    dbx_app::transfer::cancel_transfer(&transfer_id).await;
    Ok(())
}

/// Sort table names by foreign key dependency.
/// `parents_first: true` → parent tables first (insert/export order).
/// `parents_first: false` → child tables first (drop order).
#[allow(dead_code)]
#[tauri::command]
pub async fn sort_tables_by_fk_dependency(
    state: tauri::State<'_, std::sync::Arc<AppState>>,
    connection_id: String,
    database: String,
    schema: String,
    tables: Vec<String>,
    parents_first: bool,
) -> Result<Vec<String>, String> {
    dbx_app::transfer::sort_tables_by_fk_dependency(&state, &connection_id, &database, &schema, &tables, parents_first)
        .await
}
