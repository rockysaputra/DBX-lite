//! Shared fixtures for `dbx-app` integration tests. Local SQLite only.

use std::path::Path;
use std::sync::Arc;

use dbx_core::connection::AppState;
use dbx_core::models::connection::ConnectionConfig;
use dbx_core::storage::Storage;

pub const CONNECTION_ID: &str = "dbx-app-test-sqlite";
/// SQLite exposes the opened file as database and schema `main`.
pub const SQLITE_MAIN: &str = "main";

/// Builds an `AppState` whose storage, plugins and agents live in `dir`, and
/// registers an in-memory SQLite connection config for `dir/test.sqlite`, the
/// way `dbx_gpui::core_session::CoreSession::open_sqlite` does.
/// Returns the state and the connection id.
pub async fn sqlite_state(dir: &Path) -> (Arc<AppState>, String) {
    dbx_core::sql_dialect::dialect_loader::register_core_dialects();
    let storage = Storage::open(&dir.join("dbx.db")).await.expect("open storage");
    let state = Arc::new(AppState::new_with_plugin_and_agent_dir_and_app_version(
        storage,
        dir.join("plugins"),
        dir.join("agents"),
        env!("CARGO_PKG_VERSION"),
    ));

    let sqlite_file = dir.join("test.sqlite");
    // An empty file is a valid empty SQLite database.
    std::fs::File::create(&sqlite_file).expect("create sqlite file");
    let config: ConnectionConfig = serde_json::from_value(serde_json::json!({
        "id": CONNECTION_ID,
        "name": "SQLite",
        "db_type": "sqlite",
        "host": sqlite_file.to_string_lossy(),
        "port": 0,
        "username": "",
        "password": "",
        "save_password": false,
    }))
    .expect("sqlite config");
    state.configs.write().await.insert(CONNECTION_ID.to_string(), config);
    state.get_or_create_pool(CONNECTION_ID, Some(SQLITE_MAIN)).await.expect("open sqlite pool");

    (state, CONNECTION_ID.to_string())
}
