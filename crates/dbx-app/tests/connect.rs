//! `dbx_app::connect` against local SQLite files only.

use std::path::Path;
use std::sync::Arc;

use dbx_app::connect::{connect, disconnect, session_credential_status, test_connection};
use dbx_core::connection::AppState;
use dbx_core::models::connection::ConnectionConfig;
use dbx_core::storage::Storage;

const CONNECTION_ID: &str = "dbx-app-connect-sqlite";

async fn empty_state(dir: &Path) -> Arc<AppState> {
    dbx_core::sql_dialect::dialect_loader::register_core_dialects();
    let storage = Storage::open(&dir.join("dbx.db")).await.expect("open storage");
    Arc::new(AppState::new_with_plugin_and_agent_dir_and_app_version(
        storage,
        dir.join("plugins"),
        dir.join("agents"),
        env!("CARGO_PKG_VERSION"),
    ))
}

fn sqlite_config(path: &Path, password: &str, save_password: bool) -> ConnectionConfig {
    serde_json::from_value(serde_json::json!({
        "id": CONNECTION_ID,
        "name": "SQLite",
        "db_type": "sqlite",
        "host": path.to_string_lossy(),
        "port": 0,
        "username": "",
        "password": password,
        "save_password": save_password,
    }))
    .expect("sqlite config")
}

fn empty_sqlite_file(dir: &Path) -> std::path::PathBuf {
    let path = dir.join("test.sqlite");
    // An empty file is a valid empty SQLite database.
    std::fs::File::create(&path).expect("create sqlite file");
    path
}

#[tokio::test]
async fn connect_sqlite_registers_pool_and_runtime_config() {
    let dir = tempfile::tempdir().unwrap();
    let state = empty_state(dir.path()).await;
    let path = empty_sqlite_file(dir.path());

    let id = connect(&state, sqlite_config(&path, "", true), None).await.expect("connect sqlite");

    assert_eq!(id, CONNECTION_ID);
    assert!(state.pool_handle(&id).await.is_some(), "connect must register the pool");
    let stored = state.configs.read().await.get(&id).cloned().expect("runtime config");
    assert_eq!(stored.host, path.to_string_lossy());
}

#[tokio::test]
async fn test_connection_sqlite_reports_ok() {
    let dir = tempfile::tempdir().unwrap();
    let state = empty_state(dir.path()).await;
    let path = empty_sqlite_file(dir.path());

    let result = test_connection(&state, sqlite_config(&path, "", true)).await.expect("test sqlite");

    assert_eq!(result.message, "Connection successful");
    assert!(state.pool_handle(CONNECTION_ID).await.is_none(), "a test must not register a pool");
}

#[tokio::test]
async fn disconnect_removes_pool() {
    let dir = tempfile::tempdir().unwrap();
    let state = empty_state(dir.path()).await;
    let path = empty_sqlite_file(dir.path());
    let id = connect(&state, sqlite_config(&path, "", true), None).await.expect("connect sqlite");
    assert!(state.pool_handle(&id).await.is_some());

    disconnect(&state, &id, None).await.expect("disconnect");

    assert!(state.pool_handle(&id).await.is_none(), "disconnect must remove the pool");
}

#[tokio::test]
async fn connect_with_save_password_false_keeps_password_out_of_runtime_config() {
    let dir = tempfile::tempdir().unwrap();
    let state = empty_state(dir.path()).await;
    let path = dir.path().join("encrypted.sqlite");
    let key = "dbx-pass";
    {
        let pool = dbx_core::db::sqlite::connect_path_create_if_missing_with_cipher_key(path.to_str().unwrap(), key)
            .await
            .expect("create encrypted sqlite");
        pool.with_connection(|conn| conn.execute_batch("CREATE TABLE t(id INTEGER);").map_err(|err| err.to_string()))
            .expect("write encrypted sqlite");
    }

    let id = connect(&state, sqlite_config(&path, key, false), None).await.expect("connect encrypted sqlite");

    let stored = state.configs.read().await.get(&id).cloned().expect("runtime config");
    assert!(stored.password.is_empty(), "no-save password must not reach the runtime config");
    assert!(session_credential_status(&state, &id).await, "typed password lives in the session store");
    assert_eq!(state.session_credentials.get("", &id).as_deref(), Some(key));
}
