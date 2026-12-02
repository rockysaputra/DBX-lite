mod common;

use std::future::pending;
use std::time::Duration;

use dbx_app::documents::*;
use dbx_core::connection::AppState;

use common::{sqlite_state, CONNECTION_ID};

fn read_only_msg(action: &str) -> String {
    format!("Read-only mode: connection 'SQLite' has read-only protection enabled. {action} blocked.")
}

async fn read_only_state(dir: &std::path::Path) -> std::sync::Arc<AppState> {
    let (state, id) = sqlite_state(dir).await;
    assert_eq!(id, CONNECTION_ID);
    state.configs.write().await.get_mut(CONNECTION_ID).expect("config").read_only = true;
    state
}

#[tokio::test]
async fn run_cancellable_returns_the_canceled_error_when_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _) = sqlite_state(dir.path()).await;
    let canceller = state.clone();
    tokio::spawn(async move {
        // The run registers its id before the first await point yields.
        for _ in 0..200 {
            if canceller.running_queries.cancel("run-1") {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    let result: Result<(), String> = run_cancellable(&state, Some("run-1"), pending()).await;
    assert_eq!(result.unwrap_err(), dbx_core::query::canceled_error());
}

#[tokio::test]
async fn run_cancellable_without_an_id_just_awaits() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _) = sqlite_state(dir.path()).await;
    let ok = run_cancellable(&state, None, async { Ok::<_, String>(7) }).await;
    assert_eq!(ok, Ok(7));
    let err = run_cancellable(&state, None, async { Err::<u8, _>("boom".to_string()) }).await;
    assert_eq!(err, Err("boom".to_string()));
}

#[tokio::test]
async fn blank_execution_id_is_not_registered() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _) = sqlite_state(dir.path()).await;
    let probe = state.clone();
    for blank in ["", "   "] {
        let seen = run_cancellable(&state, Some(blank), async { Ok::<_, String>(probe.running_queries.cancel(blank)) })
            .await
            .unwrap();
        assert!(!seen, "blank id {blank:?} must not be registered");
    }
}

#[tokio::test]
async fn registered_id_is_removed_after_completion() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _) = sqlite_state(dir.path()).await;
    let probe = state.clone();
    // `cancel` answers true only while the id is registered; the run's own
    // future is polled once before the token, so it completes with the answer.
    let registered_during =
        run_cancellable(&state, Some("run-2"), async { Ok::<_, String>(probe.running_queries.cancel("run-2")) })
            .await
            .unwrap();
    assert!(registered_during);
    assert!(!state.running_queries.cancel("run-2"), "id must be gone after the run");
}

#[tokio::test]
async fn every_write_is_rejected_on_read_only_with_exact_text() {
    let dir = tempfile::tempdir().unwrap();
    let state = read_only_state(dir.path()).await;
    let s = &*state;
    let c = CONNECTION_ID;
    let results: Vec<(&str, Result<(), String>)> = vec![
        ("Create database", create_database(s, c, "d").await),
        ("Drop database", drop_database(s, c, "d").await),
        ("Drop collection", drop_collection(s, c, "d", "x").await),
        ("Rename collection", rename_collection(s, c, "d", "x", "y").await),
        ("Clone collection", clone_collection(s, c, "d", "x", "y").await.map(|_| ())),
        ("Create index", create_index(s, c, "d", "x", "{}", None).await.map(|_| ())),
        ("Drop indexes", drop_indexes(s, c, "d", "x", None, false).await.map(|_| ())),
        ("Create user", create_user(s, c, "d", "{}", None).await.map(|_| ())),
        ("Run MongoDB command", run_command(s, c, "d", "{}", None).await.map(|_| ())),
        ("Insert", insert_documents(s, c, "d", "x", "[]").await.map(|_| ())),
        ("Update", update_documents(s, c, "d", "x", "{}", "{}", false, None).await.map(|_| ())),
        ("Update", find_one_and_update(s, c, "d", "x", "{}", "{}", None).await.map(|_| ())),
        ("Update", find_one_and_replace(s, c, "d", "x", "{}", "{}", None).await.map(|_| ())),
        ("Delete", delete_documents(s, c, "d", "x", "{}", false).await.map(|_| ())),
        ("Delete", find_one_and_delete(s, c, "d", "x", "{}", None).await.map(|_| ())),
        ("Insert", insert_document(s, c, "d", "x", "{}", None, false).await.map(|_| ())),
        ("Update", update_document(s, c, "d", "x", "1", "{}", None).await.map(|_| ())),
        ("Delete", delete_document(s, c, "d", "x", "1", None, None).await.map(|_| ())),
    ];
    assert_eq!(results.len(), 18);
    for (action, result) in results {
        assert_eq!(result.unwrap_err(), read_only_msg(action));
    }
}

#[test]
fn action_strings_are_verbatim() {
    assert_eq!(ACTION_CREATE_DATABASE, "Create database");
    assert_eq!(ACTION_DROP_DATABASE, "Drop database");
    assert_eq!(ACTION_DROP_COLLECTION, "Drop collection");
    assert_eq!(ACTION_RENAME_COLLECTION, "Rename collection");
    assert_eq!(ACTION_CLONE_COLLECTION, "Clone collection");
    assert_eq!(ACTION_CREATE_INDEX, "Create index");
    assert_eq!(ACTION_DROP_INDEXES, "Drop indexes");
    assert_eq!(ACTION_CREATE_USER, "Create user");
    assert_eq!(ACTION_RUN_COMMAND, "Run MongoDB command");
    assert_eq!(ACTION_INSERT, "Insert");
    assert_eq!(ACTION_UPDATE, "Update");
    assert_eq!(ACTION_DELETE, "Delete");
}

#[tokio::test]
async fn gate_runs_before_the_pool() {
    let dir = tempfile::tempdir().unwrap();
    let state = read_only_state(dir.path()).await;
    let err = insert_documents(&state, CONNECTION_ID, "d", "x", "[]").await.unwrap_err();
    assert_eq!(err, read_only_msg("Insert"));
    assert!(!err.contains("Not a MongoDB"));
}

#[tokio::test]
async fn reads_on_a_sqlite_connection_fail_with_the_core_text() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _) = sqlite_state(dir.path()).await;
    let err = list_collections(&state, CONNECTION_ID, "main").await.unwrap_err();
    assert_eq!(err, "Not a MongoDB/Elasticsearch/vector connection");
}

#[test]
fn find_request_debug_prints_ids_and_lengths_only() {
    let req = FindRequest {
        connection_id: "conn-1".into(),
        database: "secretdb".into(),
        collection: "secretcoll".into(),
        skip: 0,
        limit: 50,
        filter: Some(r#"{"secret":1}"#.into()),
        projection: Some(r#"{"hidden":1}"#.into()),
        sort: Some(r#"{"order":1}"#.into()),
        collation: None,
        cursor: Some("cursor-token".into()),
        cursor_pagination: true,
        execution_id: Some("exec-1".into()),
    };
    let text = format!("{req:?}");
    for leak in ["secret", "hidden", "order", "cursor-token", "secretdb", "secretcoll"] {
        assert!(!text.contains(leak), "Debug leaked {leak}: {text}");
    }
    assert!(text.contains("conn-1") && text.contains("exec-1") && text.contains("filter_len"));
}

#[test]
fn count_mode_wire_text() {
    assert_eq!(CountMode::from_wire(None), CountMode::Accurate);
    assert_eq!(CountMode::from_wire(Some("accurate")), CountMode::Accurate);
    assert_eq!(CountMode::from_wire(Some("legacy")), CountMode::Legacy);
    assert_eq!(CountMode::from_wire(Some("other")), CountMode::Accurate);
    assert_eq!(CountMode::Accurate.as_wire(), "accurate");
    assert_eq!(CountMode::Legacy.as_wire(), "legacy");
}
