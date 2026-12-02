mod common;

use std::path::Path;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use dbx_app::query::{execute_query, ExecuteQueryRequest};
use dbx_app::transfer::{
    cancel_transfer, start_transfer, tauri_start_error, TransferProgress, TransferRequest, TransferStatus,
    MONGO_STRUCTURE_ONLY_UNSUPPORTED, MONGO_STRUCTURE_ONLY_UNSUPPORTED_LEGACY_MESSAGE,
};
use dbx_core::connection::AppState;
use dbx_core::models::connection::ConnectionConfig;

use common::{sqlite_state, SQLITE_MAIN};

const TARGET_ID: &str = "dbx-app-test-sqlite-target";
const TARGET_NAME: &str = "SQLite target";
const EVENT_TIMEOUT: Duration = Duration::from_secs(30);

/// Builds the request from the camelCase wire JSON, the way Vue sends it
/// (`api.startTransfer({ transferId, sourceConnectionId, .. })`).
fn request(source_id: &str, transfer_id: &str, content: &str) -> TransferRequest {
    serde_json::from_value(serde_json::json!({
        "transferId": transfer_id,
        "sourceConnectionId": source_id,
        "sourceDatabase": SQLITE_MAIN,
        "sourceSchema": SQLITE_MAIN,
        "sourceCatalog": null,
        "targetConnectionId": TARGET_ID,
        "targetDatabase": SQLITE_MAIN,
        "targetSchema": SQLITE_MAIN,
        "targetCatalog": null,
        "tables": ["users"],
        "createTable": true,
        "content": content,
        "mode": "append",
        "batchSize": 500
    }))
    .expect("wire request")
}

async fn run_sql(state: &Arc<AppState>, connection_id: &str, sql: &str) -> Vec<Vec<serde_json::Value>> {
    execute_query(
        state,
        ExecuteQueryRequest {
            connection_id: connection_id.to_string(),
            database: SQLITE_MAIN.to_string(),
            sql: sql.to_string(),
            ..Default::default()
        },
    )
    .await
    .expect("query")
    .rows
}

/// Registers the target config beside `common::sqlite_state`'s source, as `db_type`.
async fn register_target(state: &Arc<AppState>, dir: &Path, db_type: &str) {
    let target_file = dir.join("target.sqlite");
    std::fs::File::create(&target_file).expect("create target sqlite file");
    let config: ConnectionConfig = serde_json::from_value(serde_json::json!({
        "id": TARGET_ID,
        "name": TARGET_NAME,
        "db_type": db_type,
        "host": target_file.to_string_lossy(),
        "port": 0,
        "username": "",
        "password": "",
        "save_password": false,
    }))
    .expect("target config");
    state.configs.write().await.insert(TARGET_ID.to_string(), config);
}

/// Source `users(id int primary key, name text)` with 3 rows, plus an empty SQLite target.
async fn setup(dir: &Path) -> (Arc<AppState>, String) {
    let (state, source_id) = sqlite_state(dir).await;
    run_sql(&state, &source_id, "CREATE TABLE users(id int primary key, name text)").await;
    run_sql(&state, &source_id, "INSERT INTO users(id, name) VALUES (1, 'a'), (2, 'b'), (3, 'c')").await;
    register_target(&state, dir, "sqlite").await;
    (state, source_id)
}

fn recorder() -> (Receiver<TransferProgress>, impl Fn(TransferProgress) + Send + Sync + 'static) {
    let (tx, rx) = channel();
    (rx, move |progress| {
        let _ = tx.send(progress);
    })
}

/// Drains every event until the sender disconnects (the transfer task owns the callback and drops
/// it on return), failing after 30 s. Callers assert the terminal event is unique and last.
async fn collect_until_terminal(rx: Receiver<TransferProgress>) -> Vec<TransferProgress> {
    tokio::task::spawn_blocking(move || {
        let deadline = Instant::now() + EVENT_TIMEOUT;
        let mut events = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left) {
                Ok(progress) => events.push(progress),
                Err(RecvTimeoutError::Timeout) => panic!("progress sink not dropped within 30 s: {events:?}"),
                Err(RecvTimeoutError::Disconnected) => return events,
            }
        }
    })
    .await
    .expect("collector")
}

#[tokio::test]
async fn start_transfer_rejects_read_only_target_with_tauri_message() {
    let dir = tempfile::tempdir().unwrap();
    let (state, source_id) = setup(dir.path()).await;
    state.configs.write().await.get_mut(TARGET_ID).expect("target config").read_only = true;
    let (rx, progress) = recorder();

    let result = start_transfer(state, request(&source_id, "transfer-read-only", "structureAndData"), progress).await;

    assert_eq!(
        result,
        Err(format!("Read-only mode: connection '{TARGET_NAME}' has read-only protection enabled. Transfer blocked."))
    );
    assert!(rx.try_recv().is_err(), "no event on a rejected start");
}

#[tokio::test]
async fn mongo_structure_only_returns_error_code() {
    let dir = tempfile::tempdir().unwrap();
    let (state, source_id) = sqlite_state(dir.path()).await;
    register_target(&state, dir.path(), "mongodb").await;
    let (rx, progress) = recorder();

    let result =
        start_transfer(state, request(&source_id, "transfer-mongo-structure-only", "structureOnly"), progress).await;

    assert_eq!(result, Err(MONGO_STRUCTURE_ONLY_UNSUPPORTED.to_string()));
    assert!(rx.try_recv().is_err(), "no event on a rejected start");
}

#[test]
fn tauri_start_error_maps_mongo_code_to_legacy_message() {
    assert_eq!(MONGO_STRUCTURE_ONLY_UNSUPPORTED_LEGACY_MESSAGE, "MongoDB 暂不支持仅结构传输");
    assert_eq!(tauri_start_error(MONGO_STRUCTURE_ONLY_UNSUPPORTED.to_string()), "MongoDB 暂不支持仅结构传输");
    assert_eq!(tauri_start_error("other".to_string()), "other");
}

#[tokio::test]
async fn sqlite_to_sqlite_transfer_emits_table_done_then_terminal_done() {
    let dir = tempfile::tempdir().unwrap();
    let (state, source_id) = setup(dir.path()).await;
    let transfer_id = "transfer-sqlite-to-sqlite";
    let (rx, progress) = recorder();

    start_transfer(state.clone(), request(&source_id, transfer_id, "structureAndData"), progress).await.expect("start");
    let events = collect_until_terminal(rx).await;

    assert!(events.iter().all(|event| event.transfer_id == transfer_id));
    let table_done: Vec<_> = events.iter().filter(|event| matches!(event.status, TransferStatus::TableDone)).collect();
    assert_eq!(table_done.len(), 1, "{events:?}");
    assert_eq!(table_done[0].table, "users");
    assert_eq!(table_done[0].rows_transferred, 3);
    let last = events.last().expect("terminal event");
    assert!(last.terminal);
    assert!(matches!(last.status, TransferStatus::Done), "{last:?}");
    assert_eq!(last.error, None);
    assert_eq!(events.iter().filter(|event| event.terminal).count(), 1, "exactly one terminal event: {events:?}");
    assert!(events.last().is_some_and(|event| event.terminal), "terminal event is last: {events:?}");

    let rows = run_sql(&state, TARGET_ID, "SELECT COUNT(*) FROM users").await;
    assert_eq!(rows[0][0], serde_json::json!(3));
}

#[tokio::test]
async fn cancelled_before_first_table_emits_single_terminal_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let (state, source_id) = setup(dir.path()).await;
    let transfer_id = "transfer-cancelled-before-start";
    let (rx, progress) = recorder();

    dbx_core::transfer::set_cancelled(transfer_id).await;
    start_transfer(state, request(&source_id, transfer_id, "structureAndData"), progress).await.expect("start");
    let events = collect_until_terminal(rx).await;

    assert_eq!(events.len(), 1, "{events:?}");
    assert!(events[0].terminal, "terminal event is last: {events:?}");
    let event = &events[0];
    assert!(event.terminal);
    assert!(matches!(event.status, TransferStatus::Cancelled), "{event:?}");
    assert_eq!(event.table, "users");
    assert_eq!(event.table_index, 0);
    assert_eq!(event.transfer_id, transfer_id);
    assert!(!dbx_core::transfer::is_cancelled(transfer_id).await);
}

#[tokio::test]
async fn cancel_transfer_sets_the_core_flag() {
    let transfer_id = "transfer-cancel-sets-flag";
    assert!(!dbx_core::transfer::is_cancelled(transfer_id).await);

    cancel_transfer(transfer_id).await;

    assert!(dbx_core::transfer::is_cancelled(transfer_id).await);
    dbx_core::transfer::clear_cancelled(transfer_id).await;
}
