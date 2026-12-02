//! The query execution service over real SQLite files (P2.4 Task 3). Servers are in
//! `query_servers.rs`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dbx_app::events::QueryBatchProgress;
use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connections::connect_flow::{PasswordAnswer, PasswordPrompter};
use dbx_gpui::i18n::backend_errors::translate_structured_backend_error;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::query::executor::{
    first_failure, history_entry, BackendErrorOrString, ConnectionAccess, ExecuteRequest, ExecuteResponse, Executor,
    QueryTarget, TxnMode,
};
use dbx_gpui::query::rules::{exact_total_from_incomplete_page, MetadataRefresh};
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services::{self, Services};
use futures::future::BoxFuture;
use rusqlite::Connection;
use serde_json::json;
use tempfile::TempDir;

struct Fixture {
    _dir: TempDir,
    services: Services,
    executor: Executor,
}

struct NoPrompt;

impl PasswordPrompter for NoPrompt {
    fn request(&self, _: String, _: String) -> BoxFuture<'static, Option<PasswordAnswer>> {
        Box::pin(async { None })
    }
}

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

fn english(key: &str, args: &[(&str, &str)]) -> String {
    I18n::new(Locale::En).translate(key, args)
}

/// Temp `Services`, a SQLite file with `setup` run on it, saved as connection `c1`.
fn fixture(setup: &str) -> Fixture {
    let dir = tempfile::tempdir().expect("temp data dir");
    let store: Arc<Mutex<dyn SecretStore>> = Arc::new(Mutex::new(MemorySecretStore::default()));
    let services = services::open_with_secrets(AppPaths::at(dir.path().join("data")), store).expect("services");
    let path: PathBuf = dir.path().join("query.db");
    Connection::open(&path).unwrap().execute_batch(setup).unwrap();
    let config: ConnectionConfig = serde_json::from_value(json!({
        "id": "c1", "name": "Lite", "db_type": "sqlite", "host": path.to_string_lossy(), "port": 0,
        "username": "", "password": "",
    }))
    .expect("config");
    block(services.connections().upsert(config)).expect("save connection");
    let executor = Executor::from_services(&services, Arc::new(NoPrompt));
    Fixture { _dir: dir, services, executor }
}

fn target() -> QueryTarget {
    QueryTarget { connection_id: "c1".into(), database: "main".into(), schema: None, catalog: None }
}

fn request(sql: &str) -> ExecuteRequest {
    ExecuteRequest {
        tab_id: "tab1".into(),
        target: target(),
        sql: sql.into(),
        source_offset: None,
        page_limit: 100,
        page_offset: 0,
        max_rows: Some(100_000),
        global_timeout_secs: 60,
        timeout_inherit: false,
        continue_on_error: false,
        txn: TxnMode::Auto,
    }
}

fn run(f: &Fixture, req: ExecuteRequest) -> (ExecuteResponse, Vec<QueryBatchProgress>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    let response = block(f.executor.execute(Executor::execution_id(), req, move |progress| {
        sink.lock().unwrap().push(progress);
    }));
    let progress = seen.lock().unwrap().clone();
    (response, progress)
}

fn results(response: &ExecuteResponse) -> &[dbx_gpui::query::executor::ExecutedResult] {
    match &response.outcome {
        Ok(results) => results,
        Err(error) => panic!("expected results, got {error:?}"),
    }
}

fn numbers(count: usize) -> String {
    format!(
        "CREATE TABLE n (i INTEGER);
         WITH RECURSIVE s(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM s WHERE i < {count}) INSERT INTO n SELECT i FROM s;"
    )
}

#[test]
fn select_returns_page_of_100() {
    let f = fixture(&numbers(250));
    let (response, _) = run(&f, request("select * from n"));
    let all = results(&response);
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].result.rows.len(), 100);
    assert_eq!(response.page.page_limit, Some(100));
    assert_eq!(response.page.display_page_limit, Some(100));
    assert_eq!(response.page.page_offset, Some(0));
    assert!(response.page.count_sql.is_some(), "a page of 250 rows needs a count");
    assert!(response.page.page_sql.is_some());
    assert_eq!(response.page.base_sql, "select * from n");
    assert_eq!(response.exact_total, None, "a full page does not know the total");
    assert!(response.dispatched);
}

/// The runtime hands the surface compact rows (FB8): the cells read back as the driver gave them.
#[test]
fn rows_arrive_compact_with_their_values() {
    use dbx_gpui::grid::CellRef;
    let f = fixture(&numbers(3));
    let (response, _) = run(&f, request("select i, 'a' || i as t, null as n from n order by i"));
    let rows = &results(&response)[0].result.rows;
    assert_eq!(rows.len(), 3);
    assert_eq!(rows.cell(1, 0), Some(CellRef::Number("2")));
    assert_eq!(rows.cell(1, 1), Some(CellRef::Str("a2")));
    assert_eq!(rows.cell(2, 2), Some(CellRef::Null));
    assert_eq!(rows.cell(3, 0), None, "past the last row");
}

#[test]
fn incomplete_page_is_exact() {
    let f = fixture(&numbers(40));
    let (response, _) = run(&f, request("select * from n"));
    let only = &results(&response)[0];
    assert_eq!(only.result.rows.len(), 40);
    assert_eq!(response.exact_total, Some(40));
    assert_eq!(
        exact_total_from_incomplete_page(
            only.result.rows.len(),
            only.result.truncated,
            Some(only.result.has_more),
            response.page.use_agent_result_session,
            response.page.page_limit,
            response.page.page_offset,
        ),
        Some(40)
    );
}

#[test]
fn max_rows_caps_the_page() {
    let f = fixture(&numbers(250));
    let mut req = request("select * from n");
    req.max_rows = Some(30);
    let (response, _) = run(&f, req);
    assert_eq!(results(&response)[0].result.rows.len(), 30);
    assert_eq!(response.page.page_limit, Some(30));
    assert_eq!(response.page.display_page_limit, Some(100), "the display limit stays the page size");
}

#[test]
fn multi_statement_returns_one_result_per_statement_with_progress() {
    let f = fixture("");
    let (response, progress) = run(&f, request("select 1 as a; select 2 as b; select 3 as c"));
    let all = results(&response);
    assert_eq!(all.len(), 3);
    assert_eq!(all[2].result.columns, vec!["c".to_string()]);
    assert_eq!(progress.len(), 3);
    assert_eq!(progress.iter().map(|p| p.statement_index).collect::<Vec<_>>(), [0, 1, 2]);
    assert_eq!(progress.iter().map(|p| p.completed).collect::<Vec<_>>(), [1, 2, 3]);
    assert!(progress.iter().all(|p| p.total == 3 && p.success));
}

#[test]
fn single_statement_reports_no_progress() {
    let f = fixture("");
    let (response, progress) = run(&f, request("select 1"));
    assert_eq!(results(&response).len(), 1);
    assert!(progress.is_empty());
}

#[test]
fn continue_on_error_off_stops_at_first_error() {
    let f = fixture("");
    let (response, _) = run(&f, request("select 1; select * from nope; select 3"));
    let all = results(&response);
    assert_eq!(all.len(), 2, "the statement after the error does not run");
    assert!(!all[0].execution_error);
    assert!(all[1].execution_error);
}

#[test]
fn continue_on_error_on_runs_all() {
    let f = fixture("");
    let mut req = request("select 1; select * from nope; select 3");
    req.continue_on_error = true;
    let (response, _) = run(&f, req);
    let all = results(&response);
    assert_eq!(all.len(), 3);
    assert!(all[1].execution_error);
    assert!(!all[2].execution_error);
}

#[test]
fn error_is_structured() {
    let f = fixture("");
    let (response, _) = run(&f, request("select * from nope"));
    let failure = first_failure(&response.outcome).expect("a failure");
    let error = failure.error.expect("a structured BackendError");
    let text = translate_structured_backend_error(&english, &error, Some(&failure.raw));
    let (summary, detail) = text.split_once("\n\n").expect("summary, blank line, detail");
    assert!(!summary.is_empty() && !summary.starts_with("backendErrors."), "{text}");
    assert!(detail.contains("no such table: nope"), "{text}");
    assert_eq!(response.refresh, MetadataRefresh::None, "a failed run refreshes nothing");
}

#[test]
fn cancel_running_query_returns_true_and_the_response_still_arrives() {
    let f = fixture("");
    let slow =
        "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 1000000000) SELECT count(*) FROM c";
    let id = Executor::execution_id();
    let started = Instant::now();
    let (canceled, response) = block(async {
        let executor = f.executor.clone();
        let (run_id, req) = (id.clone(), request(slow));
        let task = tokio::spawn(async move { executor.execute(run_id, req, |_| {}).await });
        tokio::time::sleep(Duration::from_millis(500)).await;
        let canceled = f.executor.cancel(&id).await;
        let response =
            tokio::time::timeout(Duration::from_secs(20), task).await.expect("response after cancel").unwrap();
        (canceled, response)
    });
    assert_eq!(canceled, Ok(true));
    assert!(started.elapsed() < Duration::from_secs(20));
    // The executor never drops the response: a result that arrives after a successful cancel is
    // shown by the model, as Vue does. It is either the cancel error or the late result.
    assert!(response.dispatched);
    assert!(first_failure(&response.outcome).is_some() || !results(&response).is_empty());
}

#[test]
fn cancel_after_finish_returns_false_so_the_caller_leaves_the_executing_state() {
    let f = fixture("");
    let id = Executor::execution_id();
    let response = block(f.executor.execute(id.clone(), request("select 1"), |_| {}));
    assert_eq!(results(&response).len(), 1);
    assert_eq!(block(f.executor.cancel(&id)), Ok(false));
    assert_eq!(block(f.executor.cancel("never-registered")), Ok(false));
}

fn history_rows(f: &Fixture) -> Vec<(String, bool, Option<String>, String, String, Option<i64>)> {
    let connection = Connection::open(&f.services.paths.db_path).unwrap();
    let mut statement = connection
        .prepare("SELECT sql_text, success, error, activity_kind, operation, affected_rows FROM history ORDER BY executed_at")
        .unwrap();
    statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn history_row_written_per_execution() {
    let f = fixture("CREATE TABLE t (x INTEGER);");
    let t = target();

    let insert = "insert into t values (1), (2)";
    let (ok, _) = run(&f, request(insert));
    assert!(first_failure(&ok.outcome).is_none());
    block(f.executor.save_history(history_entry(&t, "Lite", insert, ok.elapsed_ms, None, ok.displayed_affected_rows)));

    let select = "select * from nope";
    let (bad, _) = run(&f, request(select));
    let failure = first_failure(&bad.outcome).expect("failure");
    let message = translate_structured_backend_error(&english, &failure.error.unwrap(), Some(&failure.raw));
    block(f.executor.save_history(history_entry(&t, "Lite", select, bad.elapsed_ms, Some(message.clone()), Some(9))));

    let rows = history_rows(&f);
    assert_eq!(rows.len(), 2);
    let success = rows.iter().find(|row| row.0 == insert).expect("insert row");
    assert!(success.1 && success.2.is_none());
    assert_eq!((success.3.as_str(), success.4.as_str()), ("data_change", "INSERT"));
    assert_eq!(success.5, Some(2));
    let failed = rows.iter().find(|row| row.0 == select).expect("select row");
    assert!(!failed.1);
    assert_eq!(failed.2.as_deref(), Some(message.as_str()));
    assert_eq!((failed.3.as_str(), failed.4.as_str()), ("query", "SELECT"));
    assert_eq!(failed.5, None, "affected rows only on success");
}

#[test]
fn history_rows_hold_no_secrets() {
    const SECRET: &str = "S3cr3t-p24";
    let f = fixture("");
    let config: ConnectionConfig = serde_json::from_value(json!({
        "id": "pg1", "name": "Down", "db_type": "postgres", "host": "127.0.0.1", "port": 1,
        "username": "u", "password": SECRET, "database": "postgres",
    }))
    .expect("config");
    block(f.services.connections().upsert(config)).expect("save");
    let down = QueryTarget { connection_id: "pg1".into(), database: "postgres".into(), schema: None, catalog: None };

    // The connect fails: the failure is recorded.
    let mut req = request("select 1");
    req.target = down.clone();
    let (refused, _) = run(&f, req);
    let failure = first_failure(&refused.outcome).expect("the connect fails");
    assert!(!refused.dispatched || failure.error.is_some() || !failure.raw.is_empty());
    block(f.executor.save_history(history_entry(
        &down,
        "Down",
        "select 1",
        refused.elapsed_ms,
        Some(failure.raw.clone()),
        None,
    )));

    // A driver message that echoes the password is scrubbed on the way in.
    block(f.executor.save_history(history_entry(
        &down,
        "Down",
        "select 1",
        1,
        Some(format!("FATAL: password authentication failed ({SECRET})")),
        None,
    )));

    // A failed query on the working connection.
    let (bad, _) = run(&f, request("select * from nope"));
    let failure = first_failure(&bad.outcome).expect("failure");
    block(f.executor.save_history(history_entry(&target(), "Lite", "select * from nope", 1, Some(failure.raw), None)));

    let rows = history_rows(&f);
    assert_eq!(rows.len(), 3);
    for row in &rows {
        assert!(!format!("{row:?}").contains(SECRET), "history row leaks the password: {row:?}");
    }
    // Nothing else in the history table either (connection name, database, target, details).
    let connection = Connection::open(&f.services.paths.db_path).unwrap();
    let mut statement = connection.prepare("SELECT * FROM history").unwrap();
    let columns = statement.column_count();
    let mut rows = statement.query([]).unwrap();
    while let Some(row) = rows.next().unwrap() {
        for index in 0..columns {
            let value: rusqlite::types::Value = row.get(index).unwrap();
            assert!(!format!("{value:?}").contains(SECRET), "column {index} leaks the password");
        }
    }
}

/// A connection whose password was typed into the prompt (`save_password: false`) has it only in
/// `AppState`; an SSH passphrase and a URL echoed by the driver are scrubbed too.
#[test]
fn history_scrubs_the_prompt_password_and_every_vaulted_secret() {
    let f = fixture("");
    let saved: ConnectionConfig = serde_json::from_value(json!({
        "id": "pg2", "name": "Prompted", "db_type": "postgres", "host": "127.0.0.1", "port": 1,
        "username": "u", "password": "", "save_password": false, "database": "postgres",
        "transport_layers": [{ "type": "ssh", "id": "hop1", "host": "j", "password": "Ssh-Pw-4411", "key_passphrase": "Phrase-5522" }],
    }))
    .expect("config");
    block(f.services.connections().upsert(saved.clone())).expect("save");
    let mut live = saved;
    live.password = "Typed-Pw-3311".into();
    block(async { f.services.state.configs.write().await.insert("pg2".into(), live) });
    let prompted =
        QueryTarget { connection_id: "pg2".into(), database: "postgres".into(), schema: None, catalog: None };

    let error = "FATAL: password authentication failed for Typed-Pw-3311 via ssh (Ssh-Pw-4411, Phrase-5522) \
                 at postgres://u:Typed-Pw-3311@127.0.0.1:1/postgres?sslpassword=Param-6633";
    block(f.executor.save_history(history_entry(&prompted, "Prompted", "select 1", 1, Some(error.to_string()), None)));

    let rows = history_rows(&f);
    assert_eq!(rows.len(), 1);
    let stored = rows[0].2.clone().expect("the error is kept");
    for secret in ["Typed-Pw-3311", "Ssh-Pw-4411", "Phrase-5522", "Param-6633"] {
        assert!(!stored.contains(secret), "{secret} leaks into history: {stored}");
    }
    assert!(stored.starts_with("FATAL: password authentication failed for ***"), "{stored}");
}

/// Holds `ensure_connected` until released, like a slow connect or an open password prompt.
struct GatedAccess {
    services: Services,
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

impl ConnectionAccess for GatedAccess {
    fn config(&self, connection_id: &str) -> BoxFuture<'static, Option<ConnectionConfig>> {
        let (services, id) = (self.services.clone(), connection_id.to_string());
        Box::pin(async move { services.connections().get(&id).await.ok().flatten() })
    }

    fn secret_configs(&self, connection_id: &str) -> BoxFuture<'static, Vec<ConnectionConfig>> {
        let config = self.config(connection_id);
        Box::pin(async move { config.await.into_iter().collect() })
    }

    fn ensure_connected(&self, config: ConnectionConfig) -> BoxFuture<'static, Result<String, String>> {
        let (entered, release) = (self.entered.clone(), self.release.clone());
        Box::pin(async move {
            entered.notify_one();
            release.notified().await;
            Ok(config.id)
        })
    }
}

/// Stop while the tab is still connecting: `cancel` answers `false` (nothing is registered), and
/// the SQL is never sent (`dispatch:skipped-cancelled`, `queryStore.ts:6458-6462`).
#[test]
fn stop_while_connecting_skips_the_dispatch() {
    let f = fixture("CREATE TABLE t (x INTEGER);");
    let (entered, release) = (Arc::new(tokio::sync::Notify::new()), Arc::new(tokio::sync::Notify::new()));
    let access = GatedAccess { services: f.services.clone(), entered: entered.clone(), release: release.clone() };
    let executor = Executor::with_access(f.services.state.clone(), f.services.storage.clone(), Arc::new(access));
    let id = Executor::execution_id();
    let (canceled, response) = block(async {
        let (runner, run_id) = (executor.clone(), id.clone());
        let task =
            tokio::spawn(async move { runner.execute(run_id, request("insert into t values (1)"), |_| {}).await });
        tokio::time::timeout(Duration::from_secs(10), entered.notified())
            .await
            .expect("the run reaches the connect step");
        let canceled = executor.cancel(&id).await;
        release.notify_one();
        let response = tokio::time::timeout(Duration::from_secs(10), task).await.expect("the run answers").unwrap();
        (canceled, response)
    });
    assert_eq!(canceled, Ok(false), "nothing was registered yet: the tab leaves the executing state");
    assert!(!response.dispatched, "the SQL was not sent");
    let count = Connection::open(f._dir.path().join("query.db"))
        .unwrap()
        .query_row("SELECT count(*) FROM t", [], |row| row.get::<_, i64>(0))
        .unwrap();
    assert_eq!(count, 0, "the insert never ran");
}

#[test]
fn ddl_reports_metadata_refresh() {
    let f = fixture("");
    let (response, _) = run(&f, request("create table t9(x)"));
    assert!(first_failure(&response.outcome).is_none());
    assert_eq!(response.refresh, MetadataRefresh::Database { schema: None });

    let (select, _) = run(&f, request("select * from t9"));
    assert_eq!(select.refresh, MetadataRefresh::None);
}

#[test]
fn close_tab_session_closes_pool() {
    let f = fixture(&numbers(3));
    let (response, _) = run(&f, request("select * from n"));
    assert!(first_failure(&response.outcome).is_none());
    let tab_session = "tab1";
    let before = block(f.services.state.connection_pools_snapshot());
    // Only meaningful when the run opened a pool of its own for the tab's client session; SQLite
    // may share the connection pool, then the close must at least leave nothing for the tab.
    let had_tab_pool = before.keys().any(|key| key.contains(tab_session));
    block(f.executor.close_tab_session(tab_session, &target(), None));
    let pools = block(f.services.state.connection_pools_snapshot());
    assert!(
        pools.keys().all(|key| !key.contains(tab_session)),
        "the tab's client session pool is closed: {:?}",
        pools.keys()
    );
    if had_tab_pool {
        assert!(pools.len() < before.len(), "the tab's pool was removed: {:?} -> {:?}", before.keys(), pools.keys());
    }
    // The shared connection is still usable.
    let (again, _) = run(&f, request("select * from n"));
    assert!(first_failure(&again.outcome).is_none());
}

#[test]
fn requires_database_blocks_dispatch() {
    let f = fixture("");
    let mut req = request("select 1");
    req.target.database = String::new();
    let (response, progress) = run(&f, req);
    assert!(response.missing_database);
    assert!(!response.dispatched, "nothing reached dbx-core");
    assert!(progress.is_empty());
    assert!(matches!(response.outcome, Err(BackendErrorOrString::Plain(_))));
    assert!(block(f.services.state.connection_pools_snapshot()).is_empty(), "no pool was opened");
}

#[test]
fn manual_transaction_on_a_database_without_transactions_runs_in_auto_commit() {
    let f = fixture("CREATE TABLE t (x INTEGER);");
    let mut req = request("insert into t values (1)");
    req.txn = TxnMode::Manual { session: None };
    let (response, _) = run(&f, req);
    assert!(first_failure(&response.outcome).is_none());
    assert!(response.forced_auto_commit);
    assert_eq!(response.txn_session, None);
}

#[test]
fn execution_ids_are_uuids() {
    let (a, b) = (Executor::execution_id(), Executor::execution_id());
    assert_ne!(a, b);
    assert_eq!(a.len(), 36);
}

#[test]
fn results_carry_their_source_statement_and_editor_range() {
    let f = fixture("");
    let sql = "select 1 as a;\nselect 2 as b";
    let mut req = request(sql);
    req.source_offset = Some(10);
    let (response, _) = run(&f, req);
    assert_eq!(results(&response).len(), 2);
    let items = &response.sources.items;
    assert_eq!(items.len(), 2);
    let first = items[0].as_ref().expect("first statement");
    let second = items[1].as_ref().expect("second statement");
    assert_eq!(first.source_statement, "select 1 as a");
    assert_eq!(second.source_statement, "select 2 as b");
    assert_eq!(first.source_from, Some(10));
    assert_eq!(second.source_from, Some(10 + sql.find("select 2").unwrap()));
    assert_eq!(second.source_to, Some(10 + sql.len()));
    assert_eq!(response.sources.sql_server_use_database, None);
}

// ---------------------------------------------------------------------------------------------
// Owner decision 2026-11-07: every result of a multi-statement run is paged
// (`BATCH_PAGINATION_OWNER_OVERRIDE`)
// ---------------------------------------------------------------------------------------------

fn first_cell(result: &dbx_gpui::query::executor::ExecutedResult) -> Option<dbx_gpui::grid::CellRef<'_>> {
    result.result.rows.cell(0, 0)
}

#[test]
fn a_two_statement_run_keeps_one_page_per_result() {
    use dbx_gpui::grid::CellRef;
    let f = fixture(&numbers(250));
    let (response, progress) = run(&f, request("select * from n order by i; select * from n order by i desc"));
    let all = results(&response);
    assert_eq!(all.len(), 2);
    for result in all {
        assert_eq!(result.result.rows.len(), 100, "a page, not the 250 rows");
        assert!(!result.result.truncated, "a page is exact");
    }
    assert_eq!(first_cell(&all[0]), Some(CellRef::Number("1")));
    assert_eq!(first_cell(&all[1]), Some(CellRef::Number("250")));
    // Tauri's rule is untouched: the whole script has no page limit; the override is per statement.
    assert_eq!(response.page.page_limit, None);
    assert_eq!(response.page.batch.len(), 2);
    assert!(response.page.batch.iter().all(|item| item.paged && item.limit == 100));
    assert_ne!(response.page.sql_to_execute, response.page.base_sql, "the statements were rewritten into pages");
    assert_eq!(response.page.base_sql, "select * from n order by i; select * from n order by i desc");
    assert_eq!(progress.len(), 2, "progress still runs per statement");
    assert!(
        response
            .sources
            .items
            .iter()
            .all(|item| item.as_ref().is_some_and(|source| !source.source_statement.contains("LIMIT"))),
        "the sources name the statements the user wrote, not the paged SQL"
    );
    assert!(dbx_gpui::query::executor::BATCH_PAGINATION_OWNER_OVERRIDE);
}

#[test]
fn the_page_size_setting_applies_to_each_result_of_a_run() {
    let f = fixture(&numbers(250));
    let mut req = request("select * from n; select * from n");
    req.page_limit = 200;
    let (response, _) = run(&f, req);
    let all = results(&response);
    assert_eq!(all.iter().map(|result| result.result.rows.len()).collect::<Vec<_>>(), [200, 200]);
    assert!(response.page.batch.iter().all(|item| item.limit == 200));
}

#[test]
fn max_rows_caps_every_page_of_a_run() {
    let f = fixture(&numbers(250));
    let mut req = request("select * from n; select * from n");
    req.max_rows = Some(30);
    let (response, _) = run(&f, req);
    assert_eq!(results(&response).iter().map(|result| result.result.rows.len()).collect::<Vec<_>>(), [30, 30]);
}

#[test]
fn a_short_result_of_a_run_is_exact_and_leaves_the_script_alone() {
    let f = fixture(&numbers(40));
    let (response, _) = run(&f, request("select * from n; select 1 as one"));
    let all = results(&response);
    assert_eq!(all[0].result.rows.len(), 40);
    assert_eq!(all[1].result.rows.len(), 1);
    assert!(!all[0].result.truncated && !all[1].result.truncated);
}

#[test]
fn a_statement_that_cannot_be_paged_keeps_at_most_one_page() {
    let f = fixture(&format!("{} CREATE TABLE m (i INTEGER);", numbers(250)));
    let (response, _) = run(&f, request("select 1 as a; insert into m select i from n returning i"));
    let all = results(&response);
    assert_eq!(all.len(), 2);
    assert_eq!(all[1].result.rows.len(), 100, "capped at the page size, not 100,000");
    assert!(all[1].result.truncated, "and said so: Tauri's `Loaded N rows (truncated)`");
    let items = &response.page.batch;
    assert!(items[0].paged && !items[1].paged, "{items:?}");
    assert_eq!(items[1].statement, "insert into m select i from n returning i");
}

#[test]
fn only_the_rewritable_statements_of_the_script_change() {
    let f = fixture(&format!("{} CREATE TABLE m (i INTEGER);", numbers(5)));
    let sql = "-- first\nselect * from n;\ninsert into m values (1);\n/* c */ select * from n";
    let (response, _) = run(&f, request(sql));
    let sent = &response.page.sql_to_execute;
    assert!(sent.starts_with("-- first\n"), "{sent}");
    assert!(sent.contains(";\ninsert into m values (1);\n/* c */ "), "untouched text between the statements: {sent}");
    assert_eq!(results(&response).len(), 3);
}

#[test]
fn a_single_statement_is_still_planned_as_before() {
    let f = fixture(&numbers(250));
    let (response, _) = run(&f, request("select * from n"));
    assert!(response.page.batch.is_empty(), "the override is for scripts of two or more statements");
    assert_eq!(response.page.page_limit, Some(100));
}

#[test]
fn the_next_page_of_a_statement_replaces_the_rows() {
    use dbx_gpui::grid::CellRef;
    let f = fixture(&numbers(250));
    let mut req = request("select * from n order by i");
    req.page_offset = 100;
    let (response, _) = run(&f, req.clone());
    let only = &results(&response)[0];
    assert_eq!(only.result.rows.len(), 100);
    assert_eq!(first_cell(only), Some(CellRef::Number("101")));
    assert_eq!(response.page.page_offset, Some(100));
    assert_eq!(response.exact_total, None);

    req.page_offset = 200;
    let (response, _) = run(&f, req);
    let only = &results(&response)[0];
    assert_eq!(only.result.rows.len(), 50, "the last page is short");
    assert_eq!(first_cell(only), Some(CellRef::Number("201")));
    assert_eq!(response.exact_total, Some(250), "a short page proves the total");
}

#[test]
fn a_page_size_change_starts_from_the_first_row() {
    use dbx_gpui::grid::CellRef;
    let f = fixture(&numbers(250));
    let mut req = request("select * from n order by i");
    req.page_limit = 200;
    req.page_offset = 0;
    let (response, _) = run(&f, req);
    let only = &results(&response)[0];
    assert_eq!(only.result.rows.len(), 200);
    assert_eq!(first_cell(only), Some(CellRef::Number("1")));
    assert_eq!(response.page.display_page_limit, Some(200));
}
