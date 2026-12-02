pub use dbx_app::export::QueryResultTextExportRequest;

#[tauri::command]
pub async fn export_query_result_json(request: QueryResultTextExportRequest) -> Result<(), String> {
    dbx_app::export::export_query_result_json(request).await
}

#[tauri::command]
pub async fn export_query_result_markdown(request: QueryResultTextExportRequest) -> Result<(), String> {
    dbx_app::export::export_query_result_markdown(request).await
}
