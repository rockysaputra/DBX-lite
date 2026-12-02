use std::sync::Arc;

use crate::commands::connection::AppState;
use dbx_core::csv_export::TableCsvExportOptions;
use tauri::State;

pub use dbx_app::export::QueryResultCsvExportRequest;

#[tauri::command]
pub async fn export_query_result_csv(request: QueryResultCsvExportRequest) -> Result<(), String> {
    dbx_app::export::export_query_result_csv(request).await
}

#[tauri::command]
pub async fn export_table_data_csv(
    state: State<'_, Arc<AppState>>,
    request: TableCsvExportOptions,
) -> Result<u64, String> {
    dbx_app::export::export_table_data_csv(&state, request).await
}
