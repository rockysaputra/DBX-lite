pub use dbx_app::export::{QueryResultXlsxExportRequest, QueryResultsXlsxExportRequest};

#[tauri::command]
pub async fn export_query_result_xlsx(request: QueryResultXlsxExportRequest) -> Result<(), String> {
    dbx_app::export::export_query_result_xlsx(request).await
}

#[tauri::command]
pub async fn export_query_results_xlsx(request: QueryResultsXlsxExportRequest) -> Result<(), String> {
    dbx_app::export::export_query_results_xlsx(request).await
}
