mod common;

use std::path::Path;
use std::sync::{Arc, Mutex};

use dbx_app::query::{execute_query, ExecuteQueryRequest};
use dbx_app::table_import::{
    cancel_table_import, import_table_file, TableImportPhase, TableImportProgress, TableImportRequest,
    TableImportStatus,
};
use dbx_core::connection::AppState;

use common::{sqlite_state, SQLITE_MAIN};

const CSV: &str = "id,name\n1,a\n2,b\n3,c\n";

/// Builds the request from the camelCase wire JSON, the way Vue sends it
/// (`TableImportDialog.vue` `api.importTableFile({ importId, connectionId, .. })`).
fn request(connection_id: &str, import_id: &str, file_path: &Path) -> TableImportRequest {
    serde_json::from_value(serde_json::json!({
        "importId": import_id,
        "connectionId": connection_id,
        "database": SQLITE_MAIN,
        "schema": SQLITE_MAIN,
        "table": "people",
        "filePath": file_path.to_string_lossy(),
        "sourceRef": null,
        "sourceFormat": "csv",
        "parseOptions": { "delimiter": ",", "hasHeader": true },
        "mappings": [
            { "sourceColumn": "id", "targetColumn": "id", "targetDataType": "" },
            { "sourceColumn": "name", "targetColumn": "name", "targetDataType": "" }
        ],
        "mode": "append",
        "createTable": false,
        "batchSize": 500,
        "retainSource": true
    }))
    .expect("wire request")
}

fn recorder() -> (Arc<Mutex<Vec<TableImportProgress>>>, impl FnMut(TableImportProgress) + Send) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    (events, move |progress| sink.lock().unwrap().push(progress))
}

async fn run_sql(state: &Arc<AppState>, connection_id: &str, sql: &str) -> usize {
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
    .len()
}

/// SQLite state with `people(id int, name text)` and the CSV written to `dir/people.csv`.
async fn setup(dir: &Path) -> (Arc<AppState>, String, std::path::PathBuf) {
    let (state, connection_id) = sqlite_state(dir).await;
    run_sql(&state, &connection_id, "CREATE TABLE people(id int, name text)").await;
    let csv = dir.join("people.csv");
    std::fs::write(&csv, CSV).expect("write csv");
    (state, connection_id, csv)
}

#[tokio::test]
async fn import_rejects_read_only_with_tauri_message() {
    let dir = tempfile::tempdir().unwrap();
    let (state, connection_id, csv) = setup(dir.path()).await;
    state.configs.write().await.get_mut(&connection_id).expect("config").read_only = true;
    let (events, progress) = recorder();

    let result = import_table_file(&state, request(&connection_id, "table-import-read-only", &csv), progress).await;

    assert_eq!(
        result.unwrap_err(),
        "Read-only mode: connection 'SQLite' has read-only protection enabled. Import blocked."
    );
    assert!(events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn csv_import_emits_finalizing_before_terminal_done() {
    let dir = tempfile::tempdir().unwrap();
    let (state, connection_id, csv) = setup(dir.path()).await;
    let (events, progress) = recorder();

    let summary =
        import_table_file(&state, request(&connection_id, "table-import-csv", &csv), progress).await.expect("import");

    let events = events.lock().unwrap();
    let finalizing = events
        .iter()
        .position(|event| event.status == TableImportStatus::Running && event.phase == TableImportPhase::Finalizing)
        .expect("finalizing event");
    assert!(
        events[..finalizing].iter().all(|event| event.status != TableImportStatus::Done),
        "Done emitted before Finalizing: {events:?}"
    );
    assert_eq!(events.iter().filter(|event| event.status == TableImportStatus::Done).count(), 1);
    assert_eq!(events.last().expect("last event").status, TableImportStatus::Done);
    assert!(events.iter().all(|event| event.import_id == "table-import-csv"));
    assert_eq!(summary.rows_imported, 3);
    assert_eq!(run_sql(&state, &connection_id, "SELECT id FROM people").await, 3);
}

#[tokio::test]
async fn cancel_before_start_is_cleared_by_the_next_import() {
    let dir = tempfile::tempdir().unwrap();
    let (state, connection_id, csv) = setup(dir.path()).await;
    let (events, progress) = recorder();

    assert!(cancel_table_import("table-import-precancel").await);
    let summary = import_table_file(&state, request(&connection_id, "table-import-precancel", &csv), progress)
        .await
        .expect("import");

    assert_eq!(events.lock().unwrap().last().expect("last event").status, TableImportStatus::Done);
    assert_eq!(summary.rows_imported, 3);
    assert_eq!(run_sql(&state, &connection_id, "SELECT id FROM people").await, 3);
}

#[tokio::test]
async fn cancel_table_import_returns_true() {
    assert!(cancel_table_import("table-import-unknown").await);
    assert!(cancel_table_import("table-import-unknown").await);
}
