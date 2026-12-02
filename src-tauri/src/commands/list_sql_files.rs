//! Thin Tauri adapters over `dbx_app::sql_files` (the scan, filters and managed
//! create/rename/delete live there so the GPUI app shares them).

use std::path::PathBuf;

pub use dbx_app::sql_files::SqlFileEntry;

#[tauri::command]
pub async fn list_sql_files_in_folder(
    folder_path: String,
    file_filter: Option<String>,
) -> Result<Vec<SqlFileEntry>, String> {
    dbx_app::sql_files::list_sql_files_in_folder(PathBuf::from(folder_path), file_filter).await
}

#[tauri::command]
pub async fn create_sql_file_in_folder(
    root_path: String,
    directory_path: String,
    file_name: String,
) -> Result<String, String> {
    dbx_app::sql_files::create_sql_file(root_path, directory_path, file_name).await
}

#[tauri::command]
pub async fn rename_sql_file_in_folder(
    root_path: String,
    file_path: String,
    file_name: String,
) -> Result<String, String> {
    dbx_app::sql_files::rename_sql_file(root_path, file_path, file_name).await
}

#[tauri::command]
pub async fn delete_sql_file_in_folder(root_path: String, file_path: String) -> Result<(), String> {
    dbx_app::sql_files::delete_sql_file(root_path, file_path).await
}
