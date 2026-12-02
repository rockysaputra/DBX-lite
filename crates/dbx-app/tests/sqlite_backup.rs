//! `dbx_app::sqlite_backup` against local SQLite files only.

mod common;

use std::path::Path;
use std::sync::Arc;

use common::{sqlite_state, CONNECTION_ID};
use dbx_app::sqlite_backup::{backup_sqlite_database, restore_sqlite_database};
use dbx_core::connection::{AppState, PoolKind};
use dbx_core::models::connection::DatabaseType;

async fn exec(state: &AppState, sql: &str) {
    let Some(PoolKind::Sqlite(pool)) = state.pool_handle(CONNECTION_ID).await else {
        panic!("sqlite pool missing");
    };
    pool.with_connection(|c| c.execute_batch(sql).map_err(|e| e.to_string())).expect("exec");
}

async fn pool_rows(state: &AppState, key: &str) -> i64 {
    let Some(PoolKind::Sqlite(pool)) = state.pool_handle(key).await else { panic!("sqlite pool missing") };
    pool.with_connection(|c| c.query_row("SELECT COUNT(*) FROM t", [], |r| r.get(0)).map_err(|e| e.to_string()))
        .expect("count")
}

/// Registers `path` as a second SQLite connection and counts its rows.
async fn count_rows(state: &AppState, path: &Path) -> i64 {
    let mut config = state.configs.read().await.get(CONNECTION_ID).unwrap().clone();
    config.id = "copy".into();
    config.host = path.to_string_lossy().to_string();
    state.configs.write().await.insert("copy".into(), config);
    let key = state.get_or_create_pool("copy", None).await.expect("open copy");
    pool_rows(state, &key).await
}

async fn seeded(dir: &Path) -> (Arc<AppState>, String) {
    let (state, id) = sqlite_state(dir).await;
    exec(&state, "CREATE TABLE t(id INTEGER); INSERT INTO t VALUES (1),(2),(3);").await;
    (state, id)
}

#[tokio::test]
async fn backup_copies_a_file_database() {
    let dir = tempfile::tempdir().unwrap();
    let (state, id) = seeded(dir.path()).await;
    let dest = dir.path().join("copy.sqlite");
    backup_sqlite_database(&state, &id, dest.to_string_lossy().to_string()).await.expect("backup");
    assert_eq!(count_rows(&state, &dest).await, 3);
}

#[tokio::test]
async fn backup_rejects_a_non_sqlite_connection() {
    let dir = tempfile::tempdir().unwrap();
    let (state, id) = sqlite_state(dir.path()).await;
    state.configs.write().await.get_mut(&id).unwrap().db_type = DatabaseType::Postgres;
    let err = backup_sqlite_database(&state, &id, "x".into()).await.unwrap_err();
    assert_eq!(err, "SQLite backup is only available for SQLite connections");
}

#[tokio::test]
async fn memory_backup_without_an_open_pool_errors() {
    let dir = tempfile::tempdir().unwrap();
    let (state, id) = sqlite_state(dir.path()).await;
    let mut config = state.configs.read().await.get(&id).unwrap().clone();
    config.id = "mem".into();
    config.host = ":memory:".into();
    // No pool is registered under the "mem" key.
    state.configs.write().await.insert("mem".into(), config);
    let dest = dir.path().join("o.sqlite").to_string_lossy().to_string();
    let err = backup_sqlite_database(&state, "mem", dest).await.unwrap_err();
    assert_eq!(err, "Open the in-memory SQLite connection before backing it up");
}

#[tokio::test]
async fn restore_replaces_the_contents() {
    let dir = tempfile::tempdir().unwrap();
    let (state, id) = seeded(dir.path()).await;
    let dest = dir.path().join("copy.sqlite");
    backup_sqlite_database(&state, &id, dest.to_string_lossy().to_string()).await.expect("backup");
    exec(&state, "INSERT INTO t VALUES (4),(5);").await;
    assert_eq!(pool_rows(&state, &id).await, 5);
    restore_sqlite_database(&state, &id, &dest.to_string_lossy()).await.expect("restore");
    assert_eq!(pool_rows(&state, &id).await, 3);
}

#[tokio::test]
async fn empty_path_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let (state, id) = sqlite_state(dir.path()).await;
    state.configs.write().await.get_mut(&id).unwrap().host = "   ".into();
    let err = backup_sqlite_database(&state, &id, "x".into()).await.unwrap_err();
    assert_eq!(err, "SQLite database path is empty");
}
