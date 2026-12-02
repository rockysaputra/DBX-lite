mod common;

use std::path::Path;
use std::sync::{Arc, Mutex};

use dbx_app::connections::ensure_connection_writable;
use dbx_app::query::{execute_query, ExecuteQueryRequest};
use dbx_app::sql_file_exec::{
    cancel_sql_file_execution, execute_sql_files, preview_sql_file, SqlFileProgress, SqlFileRequest, SqlFileStatus,
    SQL_FILE_PREVIEW_CHARS,
};
use dbx_core::connection::AppState;

use common::{sqlite_state, SQLITE_MAIN};

fn request(connection_id: &str, execution_id: &str, file_path: &Path) -> SqlFileRequest {
    SqlFileRequest {
        execution_id: execution_id.to_string(),
        connection_id: connection_id.to_string(),
        database: SQLITE_MAIN.to_string(),
        file_path: file_path.to_string_lossy().to_string(),
        continue_on_error: false,
        selected_tables: None,
    }
}

fn recorder() -> (Arc<Mutex<Vec<SqlFileProgress>>>, impl FnMut(SqlFileProgress) + Send) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    (events, move |progress| sink.lock().unwrap().push(progress))
}

async fn set_read_only(state: &AppState, connection_id: &str) {
    state.configs.write().await.get_mut(connection_id).expect("config").read_only = true;
}

fn write_script(dir: &Path, name: &str, sql: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, sql).expect("write script");
    path
}

#[tokio::test]
async fn execute_sql_files_runs_script_on_sqlite_and_ends_done() {
    let dir = tempfile::tempdir().unwrap();
    let (state, connection_id) = sqlite_state(dir.path()).await;
    let script = write_script(
        dir.path(),
        "run.sql",
        "CREATE TABLE t(id int);\nINSERT INTO t VALUES (1);\nINSERT INTO t VALUES (2);\n",
    );
    let (events, progress) = recorder();

    execute_sql_files(
        &state,
        request(&connection_id, "sql-exec-run", &script),
        vec![script.to_string_lossy().to_string()],
        progress,
    )
    .await
    .expect("execute");

    let events = events.lock().unwrap();
    assert_eq!(events.first().expect("first event").status, SqlFileStatus::Started);
    let last = events.last().expect("last event");
    assert_eq!(last.status, SqlFileStatus::Done);
    assert_eq!(last.success_count, 3);
    assert_eq!(last.failure_count, 0);
    assert!(events.iter().all(|event| event.execution_id == "sql-exec-run"));

    let result = execute_query(
        &state,
        ExecuteQueryRequest {
            connection_id,
            database: SQLITE_MAIN.to_string(),
            sql: "SELECT id FROM t".to_string(),
            ..Default::default()
        },
    )
    .await
    .expect("query");
    assert_eq!(result.rows.len(), 2);
}

#[tokio::test]
async fn execute_sql_files_rejects_read_only_before_registering() {
    let dir = tempfile::tempdir().unwrap();
    let (state, connection_id) = sqlite_state(dir.path()).await;
    set_read_only(&state, &connection_id).await;
    let script = write_script(dir.path(), "ro.sql", "CREATE TABLE t(id int);\n");
    let calls = Arc::new(Mutex::new(0usize));
    let counter = calls.clone();

    let result = execute_sql_files(
        &state,
        request(&connection_id, "sql-exec-read-only", &script),
        vec![script.to_string_lossy().to_string()],
        move |_| *counter.lock().unwrap() += 1,
    )
    .await;

    assert_eq!(
        result.unwrap_err(),
        "Read-only mode: connection 'SQLite' has read-only protection enabled. SQL file execution blocked."
    );
    assert_eq!(*calls.lock().unwrap(), 0);
    assert!(!cancel_sql_file_execution("sql-exec-read-only").await);
}

#[tokio::test]
async fn execute_sql_files_rejects_empty_list() {
    let dir = tempfile::tempdir().unwrap();
    let (state, connection_id) = sqlite_state(dir.path()).await;
    let (events, progress) = recorder();

    let result = execute_sql_files(
        &state,
        request(&connection_id, "sql-exec-empty", &dir.path().join("x.sql")),
        vec![],
        progress,
    )
    .await;

    assert_eq!(result.unwrap_err(), "No SQL files selected");
    assert!(events.lock().unwrap().is_empty());
    assert!(!cancel_sql_file_execution("sql-exec-empty").await);
}

#[tokio::test]
async fn registry_is_cleared_after_completion() {
    let dir = tempfile::tempdir().unwrap();
    let (state, connection_id) = sqlite_state(dir.path()).await;
    let script = write_script(dir.path(), "done.sql", "CREATE TABLE r(id int);\n");
    let (events, progress) = recorder();

    execute_sql_files(
        &state,
        request(&connection_id, "sql-exec-cleared", &script),
        vec![script.to_string_lossy().to_string()],
        progress,
    )
    .await
    .expect("execute");

    assert_eq!(events.lock().unwrap().last().expect("last event").status, SqlFileStatus::Done);
    assert!(!cancel_sql_file_execution("sql-exec-cleared").await);
}

#[tokio::test]
async fn cancel_unknown_execution_returns_false() {
    assert!(!cancel_sql_file_execution("sql-exec-never-started").await);
}

#[tokio::test]
async fn preview_cuts_at_20000_chars_and_reports_bootstrap() {
    let dir = tempfile::tempdir().unwrap();
    let long_sql = "SELECT 1;\n".repeat(3_000);
    assert_eq!(long_sql.chars().count(), 30_000);
    let long = write_script(dir.path(), "long.sql", &long_sql);

    let preview = preview_sql_file(long.to_string_lossy().to_string()).await.expect("preview");

    assert_eq!(SQL_FILE_PREVIEW_CHARS, 20_000);
    assert_eq!(preview.preview.chars().count(), 20_000);
    assert_eq!(preview.size_bytes, long_sql.len() as u64);
    assert_eq!(preview.file_name, "long.sql");
    assert_eq!(preview.file_path, long.to_string_lossy());

    let bootstrap = write_script(dir.path(), "use.sql", "USE app;\nCREATE TABLE t(id int);\n");
    let preview = preview_sql_file(bootstrap.to_string_lossy().to_string()).await.expect("preview");
    assert!(preview.establishes_database_context);
}

#[tokio::test]
async fn ensure_connection_writable_message_matches_tauri() {
    let dir = tempfile::tempdir().unwrap();
    let (state, connection_id) = sqlite_state(dir.path()).await;

    assert_eq!(ensure_connection_writable(&state, &connection_id, "Data import").await, Ok(()));

    set_read_only(&state, &connection_id).await;
    assert_eq!(
        ensure_connection_writable(&state, &connection_id, "Data import").await.unwrap_err(),
        "Read-only mode: connection 'SQLite' has read-only protection enabled. Data import blocked."
    );
}
