use dbx_app::support_info::{current_app_support_info, AppSupportInfo};

#[tauri::command]
pub async fn get_app_support_info() -> AppSupportInfo {
    current_app_support_info(env!("CARGO_PKG_VERSION"))
}
