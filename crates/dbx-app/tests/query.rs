mod common;

use std::sync::Arc;

use dbx_app::events::{AppEvent, EventSink, QueryBatchProgress, RecordingEventSink};
use dbx_app::query::{execute_multi, execute_query, ExecuteMultiRequest, ExecuteQueryRequest};
use serde_json::json;

use common::{sqlite_state, SQLITE_MAIN};

/// Pins the `query-batch-progress` payload to the shape the Tauri
/// `ExecuteMultiProgress` emitted, so the frontend wire format cannot drift.
#[test]
fn query_batch_progress_payload_matches_tauri_shape() {
    let event = AppEvent::QueryBatchProgress(QueryBatchProgress {
        execution_id: "e1".to_string(),
        statement_index: 0,
        completed: 1,
        total: 2,
        success: true,
        execution_time_ms: 5,
        affected_rows: 0,
        error: None,
    });

    assert_eq!(event.name(), "query-batch-progress");
    assert_eq!(
        event.payload_json(),
        json!({
            "executionId": "e1",
            "statementIndex": 0,
            "completed": 1,
            "total": 2,
            "success": true,
            "executionTimeMs": 5,
            "affectedRows": 0
        })
    );
}

#[test]
fn query_batch_progress_payload_carries_error_when_set() {
    let error = dbx_core::backend_error::BackendError::from_sql_detail("boom");
    let event = AppEvent::QueryBatchProgress(QueryBatchProgress {
        execution_id: "e1".to_string(),
        statement_index: 1,
        completed: 2,
        total: 2,
        success: false,
        execution_time_ms: 5,
        affected_rows: 0,
        error: Some(error.clone()),
    });

    let payload = event.payload_json();
    assert_eq!(payload["success"], json!(false));
    assert_eq!(payload["error"], serde_json::to_value(&error).unwrap());
}

#[tokio::test]
async fn execute_query_returns_rows_from_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let (state, connection_id) = sqlite_state(dir.path()).await;

    let result = execute_query(
        &state,
        ExecuteQueryRequest {
            connection_id,
            database: SQLITE_MAIN.to_string(),
            sql: "SELECT 1 AS a, 'x' AS b".to_string(),
            ..Default::default()
        },
    )
    .await
    .expect("query");

    assert_eq!(result.rows.len(), 1);
    assert_eq!(result.columns, vec!["a".to_string(), "b".to_string()]);
}

fn multi_request(connection_id: String, execution_id: Option<&str>) -> ExecuteMultiRequest {
    ExecuteMultiRequest {
        connection_id,
        database: SQLITE_MAIN.to_string(),
        sql: "SELECT 1; SELECT 2".to_string(),
        execution_id: execution_id.map(str::to_string),
        ..Default::default()
    }
}

#[tokio::test]
async fn execute_multi_emits_progress_per_statement() {
    let dir = tempfile::tempdir().unwrap();
    let (state, connection_id) = sqlite_state(dir.path()).await;
    let sink = Arc::new(RecordingEventSink::default());

    let results = execute_multi(&state, multi_request(connection_id, Some("e1")), sink.clone() as Arc<dyn EventSink>)
        .await
        .expect("multi");
    assert_eq!(results.len(), 2);

    let events = sink.events.lock().unwrap();
    assert_eq!(events.len(), 2);
    let completed: Vec<usize> = events
        .iter()
        .map(|event| {
            assert_eq!(event.name(), "query-batch-progress");
            let AppEvent::QueryBatchProgress(progress) = event;
            assert_eq!(progress.execution_id, "e1");
            assert_eq!(progress.total, 2);
            progress.completed
        })
        .collect();
    assert_eq!(completed, vec![1, 2]);
}

#[tokio::test]
async fn execute_multi_without_execution_id_emits_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (state, connection_id) = sqlite_state(dir.path()).await;
    let sink = Arc::new(RecordingEventSink::default());

    let results = execute_multi(&state, multi_request(connection_id, None), sink.clone() as Arc<dyn EventSink>)
        .await
        .expect("multi");

    assert_eq!(results.len(), 2);
    assert!(sink.events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn cancel_query_is_false_for_an_unknown_execution() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _connection_id) = sqlite_state(dir.path()).await;

    assert!(!dbx_app::query::cancel_query(&state, "no-such-execution").await);
}

#[tokio::test]
async fn cancel_query_is_false_once_the_execution_has_finished() {
    let dir = tempfile::tempdir().unwrap();
    let (state, connection_id) = sqlite_state(dir.path()).await;
    let sink = Arc::new(RecordingEventSink::default());

    execute_multi(&state, multi_request(connection_id, Some("done-1")), sink as Arc<dyn EventSink>)
        .await
        .expect("multi");

    assert!(!dbx_app::query::cancel_query(&state, "done-1").await);
}
