mod common;

use std::path::Path;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use dbx_app::database_export::{
    run_database_export_until_terminal, start_database_export, DatabaseExportRequest, ExportProgress, ExportStatus,
};
use dbx_app::query::{execute_query, ExecuteQueryRequest};
use dbx_core::connection::AppState;

use common::{sqlite_state, SQLITE_MAIN};

const EVENT_TIMEOUT: Duration = Duration::from_secs(30);

/// Builds the request from the camelCase wire JSON, the way Vue sends it
/// (`api.exportDatabaseSql({ exportId, connectionId, .. })`).
fn request(connection_id: &str, export_id: &str, file_path: &Path) -> DatabaseExportRequest {
    serde_json::from_value(serde_json::json!({
        "exportId": export_id,
        "connectionId": connection_id,
        "database": SQLITE_MAIN,
        "schema": SQLITE_MAIN,
        "filePath": file_path.to_string_lossy(),
        "selectedTables": [],
        "excludedTables": [],
        "includeStructure": true,
        "includeData": true,
        "includeObjects": false,
        "batchSize": 100
    }))
    .expect("wire request")
}

async fn run_sql(state: &Arc<AppState>, connection_id: &str, sql: &str) {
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
    .expect("query");
}

fn recorder() -> (Receiver<ExportProgress>, impl Fn(ExportProgress) + Send + Sync + 'static) {
    let (tx, rx) = channel();
    (rx, move |progress| {
        let _ = tx.send(progress);
    })
}

/// Collects every event until the export task drops the callback, failing after 30 s. Waiting for
/// the drop (not the first terminal status) also catches a stray event after the terminal one.
async fn collect_all(rx: Receiver<ExportProgress>) -> Vec<ExportProgress> {
    tokio::task::spawn_blocking(move || {
        let deadline = Instant::now() + EVENT_TIMEOUT;
        let mut events = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left) {
                Ok(progress) => events.push(progress),
                Err(RecvTimeoutError::Timeout) => panic!("export did not finish within 30 s: {events:?}"),
                Err(RecvTimeoutError::Disconnected) => return events,
            }
        }
    })
    .await
    .expect("collector")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sqlite_database_export_writes_file_and_ends_done() {
    let dir = tempfile::tempdir().unwrap();
    let (state, connection_id) = sqlite_state(dir.path()).await;
    run_sql(&state, &connection_id, "CREATE TABLE users(id int primary key, name text)").await;
    run_sql(&state, &connection_id, "INSERT INTO users(id, name) VALUES (1, 'a'), (2, 'b')").await;
    let output = dir.path().join("dump.sql");
    let (rx, progress) = recorder();

    start_database_export(state, request(&connection_id, "database-export-done", &output), progress);
    let events = collect_all(rx).await;

    assert!(events.iter().all(|event| event.export_id == "database-export-done"));
    let last = events.last().expect("at least one event");
    assert!(matches!(last.status, ExportStatus::Done), "last event: {last:?}");
    assert_eq!(last.error, None);
    assert!(!events.iter().any(|event| matches!(event.status, ExportStatus::Error)), "no error event: {events:?}");
    let dump = std::fs::read_to_string(&output).expect("dump file");
    assert!(dump.contains("CREATE TABLE"), "dump: {dump}");
    assert!(!dbx_core::database_export::is_export_cancelled("database-export-done").await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_export_synthesizes_error_event() {
    let dir = tempfile::tempdir().unwrap();
    let (state, connection_id) = sqlite_state(dir.path()).await;
    run_sql(&state, &connection_id, "CREATE TABLE users(id int primary key, name text)").await;
    // The core creates a missing parent directory (`ensure_export_destination_dir`), so the parent
    // is a regular file: the directory cannot exist and cannot be created.
    let blocker = dir.path().join("missing-directory");
    std::fs::write(&blocker, "not a directory").unwrap();
    let output = blocker.join("dump.sql");
    let (rx, progress) = recorder();

    start_database_export(state, request(&connection_id, "database-export-error", &output), progress);
    let events = collect_all(rx).await;

    let last = events.last().expect("at least one event");
    assert!(matches!(last.status, ExportStatus::Error), "last event: {last:?}");
    assert_eq!(last.export_id, "database-export-error");
    assert!(last.error.is_some());
    assert_eq!(last.total_objects, 0);
    assert!(!last.preparing);
    assert!(!events.iter().any(|event| matches!(event.status, ExportStatus::Done)), "no done event: {events:?}");
    assert!(!output.exists());
}

/// `runDatabaseExportUntilTerminal` resolves with the `Done` event, after `progress` saw it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn until_terminal_returns_done_for_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let (state, connection_id) = sqlite_state(dir.path()).await;
    run_sql(&state, &connection_id, "CREATE TABLE users(id int primary key, name text)").await;
    run_sql(&state, &connection_id, "INSERT INTO users(id, name) VALUES (1, 'a')").await;
    let output = dir.path().join("until-terminal.sql");
    let (rx, progress) = recorder();

    let terminal = tokio::time::timeout(
        EVENT_TIMEOUT,
        run_database_export_until_terminal(state, request(&connection_id, "until-terminal-done", &output), progress),
    )
    .await
    .expect("terminal within 30 s")
    .expect("Done is Ok");

    assert!(matches!(terminal.status, ExportStatus::Done), "terminal: {terminal:?}");
    assert_eq!(terminal.export_id, "until-terminal-done");
    let seen: Vec<ExportProgress> = rx.try_iter().collect();
    assert!(
        seen.last().is_some_and(|event| matches!(event.status, ExportStatus::Done)),
        "progress saw the terminal: {seen:?}"
    );
    assert!(std::fs::read_to_string(&output).expect("dump file").contains("CREATE TABLE"));
}

/// An `Error` event rejects with the event's error. The core creates a missing parent directory,
/// so the parent is a regular file (as `failed_export_synthesizes_error_event`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn until_terminal_maps_error_event_to_err() {
    let dir = tempfile::tempdir().unwrap();
    let (state, connection_id) = sqlite_state(dir.path()).await;
    run_sql(&state, &connection_id, "CREATE TABLE users(id int primary key, name text)").await;
    let blocker = dir.path().join("missing-directory");
    std::fs::write(&blocker, "not a directory").unwrap();
    let output = blocker.join("dump.sql");
    let (rx, progress) = recorder();

    let error = tokio::time::timeout(
        EVENT_TIMEOUT,
        run_database_export_until_terminal(state, request(&connection_id, "until-terminal-error", &output), progress),
    )
    .await
    .expect("terminal within 30 s")
    .expect_err("Error is Err");

    let seen: Vec<ExportProgress> = rx.try_iter().collect();
    let last = seen.last().expect("progress saw the error event");
    assert!(matches!(last.status, ExportStatus::Error), "last event: {last:?}");
    assert_eq!(last.error.as_deref(), Some(error.as_str()), "the Err carries the event's error");
    assert!(!error.is_empty());
}
