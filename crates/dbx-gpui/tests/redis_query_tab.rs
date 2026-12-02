//! P5.4 Task 4: `Executor::execute_redis` over a fake `BatchExec` through the executor seam, and the run-family rules.
//! The tab-level behaviour (grid results, the target move, dialogs, the shield button, Stop) is in
//! `src/query/query_surface/redis_tests.rs`, which needs the surface's private executor.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;

use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::query::executor::{
    BackendErrorOrString, ConnectionAccess, ExecuteRequest, Executor, QueryTarget, TxnMode,
};
use dbx_gpui::query::rules::{run_family, RunFamily};
use dbx_gpui::redis::query_run::BatchExec;
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services::{self, Services};
use futures::future::BoxFuture;
use serde_json::{json, Value};
use tempfile::TempDir;

fn config(db_type: &str) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "c1", "name": "Cache", "db_type": db_type, "host": "127.0.0.1", "port": 1, "username": "", "password": "hunter2",
    }))
    .expect("config")
}

struct Access {
    config: ConnectionConfig,
    connect: Result<(), String>,
}

impl ConnectionAccess for Access {
    fn config(&self, _: &str) -> BoxFuture<'static, Option<ConnectionConfig>> {
        let config = self.config.clone();
        Box::pin(async move { Some(config) })
    }

    fn secret_configs(&self, _: &str) -> BoxFuture<'static, Vec<ConnectionConfig>> {
        let config = self.config.clone();
        Box::pin(async move { vec![config] })
    }

    fn ensure_connected(&self, config: ConnectionConfig) -> BoxFuture<'static, Result<String, String>> {
        let answer = self.connect.clone().map(|()| config.id);
        Box::pin(async move { answer })
    }
}

#[derive(Default)]
struct Fake {
    replies: Mutex<HashMap<String, Result<Value, String>>>,
    calls: Mutex<Vec<(u32, String, bool)>>,
    thread: Mutex<Option<ThreadId>>,
}

impl BatchExec for Fake {
    fn run(&self, _: &str, db: u32, command: &str, skip: bool) -> BoxFuture<'static, Result<Value, String>> {
        *self.thread.lock().unwrap() = Some(std::thread::current().id());
        self.calls.lock().unwrap().push((db, command.to_string(), skip));
        let reply = self.replies.lock().unwrap().get(command).cloned().unwrap_or_else(|| Ok(json!("OK")));
        Box::pin(async move { reply })
    }
}

struct Rig {
    _dir: TempDir,
    _services: Services,
    executor: Executor,
    fake: Arc<Fake>,
}

fn rig(connect: Result<(), String>) -> Rig {
    let dir = tempfile::tempdir().expect("temp dir");
    let store: Arc<Mutex<dyn SecretStore>> = Arc::new(Mutex::new(MemorySecretStore::default()));
    let services = services::open_with_secrets(AppPaths::at(dir.path().join("data")), store).expect("services");
    let fake = Arc::new(Fake::default());
    let access = Arc::new(Access { config: config("redis"), connect });
    let executor =
        Executor::with_access(services.state.clone(), services.storage.clone(), access).with_batch_exec(fake.clone());
    Rig { _dir: dir, _services: services, executor, fake }
}

fn request(sql: &str, database: &str, source_offset: Option<usize>) -> ExecuteRequest {
    ExecuteRequest {
        tab_id: "tab".into(),
        target: QueryTarget { connection_id: "c1".into(), database: database.into(), schema: None, catalog: None },
        sql: sql.into(),
        source_offset,
        page_limit: 100,
        page_offset: 0,
        max_rows: None,
        global_timeout_secs: 0,
        timeout_inherit: true,
        continue_on_error: false,
        txn: TxnMode::Auto,
    }
}

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    futures::executor::block_on(future)
}

#[test]
fn run_family_maps_sql_redis_other_and_no_connection() {
    assert_eq!(run_family(None), RunFamily::Sql);
    for sql in ["sqlite", "postgres", "mysql", "sqlserver"] {
        assert_eq!(run_family(Some(&config(sql))), RunFamily::Sql, "{sql}");
    }
    assert_eq!(run_family(Some(&config("redis"))), RunFamily::Redis);
    for other in ["mongodb", "elasticsearch", "dynamodb"] {
        assert_eq!(run_family(Some(&config(other))), RunFamily::Other, "{other}");
    }
}

#[test]
fn one_result_per_command_with_sources_and_the_final_database() {
    let rig = rig(Ok(()));
    rig.fake.replies.lock().unwrap().insert("BAD".into(), Err("ERR unknown command for hunter2".into()));
    rig.fake.replies.lock().unwrap().insert("GET a".into(), Ok(json!("1")));
    let sql = "SET a 1\nBAD\nSELECT 4\nGET a";
    // Command ranges as `executableStatementRanges` gives them: 0..7, 8..11, 12..20, 21..26.
    let ranges = [Some(0..7), Some(8..11), Some(12..20), Some(21..26)];
    let resp = block(rig.executor.execute_redis("e1", &request(sql, "0", Some(100)), false, &ranges));
    assert!(resp.dispatched);
    assert_eq!(resp.final_database.as_deref(), Some("4"));
    let results = resp.outcome.expect("results");
    assert_eq!(results.len(), 4);
    assert!(!results[0].execution_error && results[1].execution_error);
    // The error text is scrubbed of the connection's secret.
    let message = match results[1].result.rows.cell(0, 0) {
        Some(dbx_gpui::grid::CellRef::Str(text)) => text.to_string(),
        other => panic!("{other:?}"),
    };
    assert!(message.contains("ERR unknown command") && !message.contains("hunter2"), "{message}");
    assert_eq!(resp.sources.items.len(), 4);
    let third = resp.sources.items[2].as_ref().expect("annotation");
    assert_eq!(
        (third.source_statement.as_str(), third.source_from, third.source_to),
        ("SELECT 4", Some(112), Some(120))
    );
    // `GET a` ran on db 4 after the SELECT.
    assert_eq!(rig.fake.calls.lock().unwrap().iter().map(|call| call.0).collect::<Vec<_>>(), [0, 0, 0, 4]);
    // `SET` is a mutation: its database is recorded.
    assert_eq!(resp.redis_invalidated_dbs.first(), Some(&0));
}

#[test]
fn final_database_is_always_the_database_the_batch_ended_on() {
    let rig = rig(Ok(()));
    let resp = block(rig.executor.execute_redis("e1", &request("GET a", "2", None), true, &[None]));
    assert_eq!(resp.final_database.as_deref(), Some("2"), "the surface compares it with the tab's database");
    assert_eq!(
        rig.fake.calls.lock().unwrap()[0],
        (2, "GET a".to_string(), true),
        "starts on the tab database, skip forwarded"
    );
    assert!(resp.redis_invalidated_dbs.is_empty());
    let resp = block(rig.executor.execute_redis("e2", &request("SELECT 2", "2", None), false, &[None]));
    assert_eq!(resp.final_database.as_deref(), Some("2"), "SELECT to the same database ends on it");
    let resp = block(rig.executor.execute_redis("e3", &request("GET a", "", None), false, &[None]));
    assert_eq!(resp.final_database.as_deref(), Some("0"), "an empty tab database is database 0 (QS:5920)");
}

#[test]
fn a_connect_failure_is_a_failed_response() {
    let rig = rig(Err("Connection refused".into()));
    let resp = block(rig.executor.execute_redis("e1", &request("GET a", "0", None), false, &[None]));
    assert!(!resp.dispatched);
    match resp.outcome {
        Err(BackendErrorOrString::Plain(text)) => assert_eq!(text, "Connection refused"),
        other => panic!("{other:?}"),
    }
    assert!(rig.fake.calls.lock().unwrap().is_empty());
    assert_eq!(resp.final_database, None);
}

#[test]
fn the_batch_runs_off_the_calling_thread() {
    let rig = rig(Ok(()));
    block(rig.executor.execute_redis("e1", &request("GET a", "0", None), false, &[None]));
    let ran_on = rig.fake.thread.lock().unwrap().expect("ran");
    assert_ne!(ran_on, std::thread::current().id());
}

#[test]
fn a_blank_batch_is_refused_without_calling_the_backend() {
    let rig = rig(Ok(()));
    let resp = block(rig.executor.execute_redis("e1", &request("\u{feff}\n ", "0", None), false, &[]));
    assert!(resp.outcome.is_err() && !resp.dispatched);
    assert!(rig.fake.calls.lock().unwrap().is_empty());
}
