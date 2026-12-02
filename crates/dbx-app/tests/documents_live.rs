//! Live MongoDB tests. `#[ignore]`; set `DBX_GPUI_TEST_MONGO_URL` (a MongoDB on
//! 127.0.0.1, e.g. `mongodb://127.0.0.1:27017`) and run with `--ignored`.
//! They use the throwaway database `dbx_p55_docs`, dropped at the end.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use dbx_app::documents::*;
use dbx_core::connection::AppState;
use dbx_core::models::connection::ConnectionConfig;

const ID: &str = "dbx-app-test-mongo";
const DB: &str = "dbx_p55_docs";

/// Every test uses `DB` and drops it when done, so they must not overlap: the guard serialises them.
static DB_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

async fn mongo_state(dir: &std::path::Path) -> (Arc<AppState>, std::sync::MutexGuard<'static, ()>) {
    let lock = DB_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let url = std::env::var("DBX_GPUI_TEST_MONGO_URL").expect("DBX_GPUI_TEST_MONGO_URL");
    let (state, _) = common::sqlite_state(dir).await;
    let rest = url.trim_start_matches("mongodb://").trim_end_matches('/');
    let (host, port) = rest.rsplit_once(':').unwrap_or((rest, "27017"));
    let config: ConnectionConfig = serde_json::from_value(serde_json::json!({
        "id": ID, "name": "Mongo", "db_type": "mongodb", "host": host,
        "port": port.parse::<u16>().unwrap(),
        "username": "", "password": "", "save_password": false,
    }))
    .expect("mongo config");
    state.configs.write().await.insert(ID.to_string(), config);
    let _ = drop_database(&state, ID, DB).await;
    (state, lock)
}

fn find_req(collection: &str, filter: Option<&str>, sort: Option<&str>, execution_id: Option<&str>) -> FindRequest {
    FindRequest {
        connection_id: ID.into(),
        database: DB.into(),
        collection: collection.into(),
        skip: 0,
        limit: 10,
        filter: filter.map(str::to_string),
        projection: None,
        sort: sort.map(str::to_string),
        collation: None,
        cursor: None,
        cursor_pagination: false,
        execution_id: execution_id.map(str::to_string),
    }
}

async fn seed(state: &AppState, collection: &str, count: usize) {
    let docs: Vec<String> = (0..count).map(|i| format!(r#"{{"n":{i},"k":{}}}"#, (i * 7919) % 10007)).collect();
    for chunk in docs.chunks(10_000) {
        insert_documents(state, ID, DB, collection, &format!("[{}]", chunk.join(","))).await.unwrap();
    }
}

#[tokio::test]
#[ignore]
async fn live_find_total_is_estimated_without_a_filter_and_exact_with_one() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _lock) = mongo_state(dir.path()).await;
    seed(&state, "totals", 120).await;
    let all = find_documents(&state, &find_req("totals", None, None, None)).await.unwrap();
    let filtered = find_documents(&state, &find_req("totals", Some(r#"{"n":{"$lt":25}}"#), None, None)).await.unwrap();
    assert_eq!(filtered.total, 25);
    assert!(all.total > 0);
    assert!(!all.total_is_exact && filtered.total_is_exact, "estimated without a filter, exact with one");
    drop_database(&state, ID, DB).await.unwrap();
}

#[tokio::test]
#[ignore]
async fn live_count_accurate_matches_the_filter() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _lock) = mongo_state(dir.path()).await;
    seed(&state, "counts", 100).await;
    let n = count_documents(&state, ID, DB, "counts", Some(r#"{"n":{"$gte":40}}"#), CountMode::Accurate, None)
        .await
        .unwrap();
    assert_eq!(n, 60);
    drop_database(&state, ID, DB).await.unwrap();
}

#[tokio::test]
#[ignore]
async fn live_cancel_stops_a_slow_sorted_find() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _lock) = mongo_state(dir.path()).await;
    seed(&state, "slow", 300_000).await;
    let canceller = state.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        canceller.running_queries.cancel("live-cancel");
    });
    let started = Instant::now();
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        find_documents(&state, &find_req("slow", None, Some(r#"{"k":-1,"n":1}"#), Some("live-cancel"))),
    )
    .await
    .expect("cancel must end the find within the bound");
    assert_eq!(result.unwrap_err(), dbx_core::query::canceled_error());
    assert!(started.elapsed() < Duration::from_secs(10));
    drop_database(&state, ID, DB).await.unwrap();
}

#[tokio::test]
#[ignore]
async fn live_insert_update_delete_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _lock) = mongo_state(dir.path()).await;
    let oid = "507f1f77bcf86cd799439011";
    insert_document(&state, ID, DB, "rt", &format!(r#"{{"_id":{{"$oid":"{oid}"}},"v":1}}"#), None, false)
        .await
        .unwrap();
    insert_document(&state, ID, DB, "rt", r#"{"_id":"str-id","v":1}"#, None, false).await.unwrap();
    insert_document(&state, ID, DB, "rt", r#"{"_id":{"$numberLong":"9007199254740993"},"v":1}"#, None, true)
        .await
        .unwrap();
    for id in
        [format!(r#"{{"$oid":"{oid}"}}"#), "str-id".to_string(), r#"{"$numberLong":"9007199254740993"}"#.to_string()]
    {
        let updated = update_document(&state, ID, DB, "rt", &id, r#"{"v":2}"#, None).await.unwrap();
        assert_eq!(updated, 1, "update {id}");
        let deleted = delete_document(&state, ID, DB, "rt", &id, None, None).await.unwrap();
        assert_eq!(deleted, 1, "delete {id}");
    }
    drop_database(&state, ID, DB).await.unwrap();
}

#[tokio::test]
#[ignore]
async fn live_list_collections_includes_view_and_timeseries_kinds() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _lock) = mongo_state(dir.path()).await;
    seed(&state, "base", 1).await;
    run_command(&state, ID, DB, r#"{"create":"v1","viewOn":"base","pipeline":[]}"#, None).await.unwrap();
    run_command(&state, ID, DB, r#"{"create":"ts1","timeseries":{"timeField":"t"}}"#, None).await.unwrap();
    let infos = list_collections(&state, ID, DB).await.unwrap();
    let kind_of = |name: &str| {
        infos.iter().find(|info| info.name == name).map(|info| info.kind.clone().unwrap_or_default().to_lowercase())
    };
    assert!(kind_of("v1").is_some_and(|k| k.contains("view")));
    assert!(kind_of("ts1").is_some_and(|k| k.contains("time")));
    drop_database(&state, ID, DB).await.unwrap();
}

#[tokio::test]
#[ignore]
async fn live_list_indexes_returns_the_id_index_with_an_empty_schema() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _lock) = mongo_state(dir.path()).await;
    seed(&state, "idx", 1).await;
    let indexes = list_indexes(&state, ID, DB, "idx").await.unwrap();
    assert!(indexes.iter().any(|index| index.name == "_id_"));
    drop_database(&state, ID, DB).await.unwrap();
}
