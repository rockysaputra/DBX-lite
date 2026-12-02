//! The query execution service against real servers (P2.4 Task 3, Step 5): PostgreSQL, MySQL and
//! SQL Server. All `#[ignore]`: they read `DBX_GPUI_TEST_PG_URL`, `DBX_GPUI_TEST_MYSQL_URL` and
//! `DBX_GPUI_TEST_MSSQL_URL` (throwaway containers on 127.0.0.1) and skip when one is unset.
//!
//! Each test creates `dbx_p24_<name>` (a schema on PostgreSQL, a database on MySQL and SQL Server)
//! and drops it again, also when an assertion fails.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connections::connect_flow::{PasswordAnswer, PasswordPrompter};
use dbx_gpui::connections::form::{ConnectionForm, GlobalTimeouts};
use dbx_gpui::connections::submit::connection_config_for_submit;
use dbx_gpui::i18n::backend_errors::translate_structured_backend_error;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::query::executor::{first_failure, ExecuteRequest, ExecuteResponse, Executor, QueryTarget, TxnMode};
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services::{self, Services};
use futures::future::BoxFuture;
use tempfile::TempDir;

const GLOBAL: GlobalTimeouts = GlobalTimeouts { connect_secs: 10, query_secs: 60 };

struct Fixture {
    _dir: TempDir,
    services: Services,
    executor: Executor,
    config: ConnectionConfig,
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

fn server_url(var: &str) -> Option<String> {
    match std::env::var(var) {
        Ok(url) if !url.trim().is_empty() => Some(url),
        _ => {
            eprintln!("skipped: {var} is not set");
            None
        }
    }
}

/// The config the dialog builds from a pasted Connection URL, saved as connection `c1`.
fn fixture(url: &str) -> Fixture {
    let dir = tempfile::tempdir().expect("temp data dir");
    let store: Arc<Mutex<dyn SecretStore>> = Arc::new(Mutex::new(MemorySecretStore::default()));
    let services = services::open_with_secrets(AppPaths::at(dir.path().join("data")), store).expect("services");
    let mut form = ConnectionForm::new_default(GLOBAL, false);
    form.url_input = url.to_string();
    form.apply_url().unwrap_or_else(|error| panic!("the URL does not parse: {error}"));
    let mut random = || 7u32;
    let config = connection_config_for_submit(&form, "c1", &mut random)
        .unwrap_or_else(|error| panic!("submit: {error:?}"))
        .config;
    block(services.connections().upsert(config.clone())).expect("save connection");
    let executor = Executor::from_services(&services, Arc::new(NoPrompt));
    Fixture { _dir: dir, services, executor, config }
}

/// The database a URL without a path means: PostgreSQL's `postgres`, MySQL's `mysql` (an existing
/// schema), SQL Server's `master`. Each server has the one name; `postgres` does not exist on the
/// other two.
fn default_database(f: &Fixture) -> String {
    use dbx_core::models::connection::DatabaseType;
    f.config.database.clone().filter(|database| !database.is_empty()).unwrap_or_else(|| {
        match f.config.db_type {
            DatabaseType::Mysql => "mysql",
            DatabaseType::SqlServer => "master",
            _ => "postgres",
        }
        .to_string()
    })
}

fn target(database: &str) -> QueryTarget {
    QueryTarget { connection_id: "c1".into(), database: database.into(), schema: None, catalog: None }
}

fn request(tab: &str, database: &str, sql: &str) -> ExecuteRequest {
    ExecuteRequest {
        tab_id: tab.into(),
        target: target(database),
        sql: sql.into(),
        source_offset: None,
        page_limit: 100,
        page_offset: 0,
        max_rows: Some(100_000),
        global_timeout_secs: 120,
        timeout_inherit: false,
        continue_on_error: false,
        txn: TxnMode::Auto,
    }
}

fn run(f: &Fixture, req: ExecuteRequest) -> ExecuteResponse {
    block(f.executor.execute(Executor::execution_id(), req, |_| {}))
}

/// One statement through the shared pool (a second connection next to the tab's client session).
fn exec(f: &Fixture, database: &str, sql: &str) {
    block(dbx_app::query::execute_query(
        &f.services.state,
        dbx_app::query::ExecuteQueryRequest {
            connection_id: "c1".into(),
            database: database.into(),
            sql: sql.into(),
            ..Default::default()
        },
    ))
    .unwrap_or_else(|error| panic!("{sql}: {:?}", error.detail().unwrap_or(error.code())));
}

/// First cell of the first row as text.
fn scalar(f: &Fixture, database: &str, sql: &str) -> String {
    let result = block(dbx_app::query::execute_query(
        &f.services.state,
        dbx_app::query::ExecuteQueryRequest {
            connection_id: "c1".into(),
            database: database.into(),
            sql: sql.into(),
            ..Default::default()
        },
    ))
    .unwrap_or_else(|error| panic!("{sql}: {:?}", error.detail().unwrap_or(error.code())));
    match result.rows.first().and_then(|row| row.first()) {
        Some(serde_json::Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

struct Cleanup<'a>(Box<dyn FnMut() + 'a>);

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        (self.0)();
    }
}

/// Starts `sql`, cancels it after 500 ms, and returns (cancel result, response, elapsed).
fn run_and_cancel(f: &Fixture, database: &str, sql: &str) -> (Result<bool, String>, ExecuteResponse, Duration) {
    let id = Executor::execution_id();
    let started = Instant::now();
    let (canceled, response) = block(async {
        let executor = f.executor.clone();
        let (run_id, req) = (id.clone(), request("cancel-tab", database, sql));
        let task = tokio::spawn(async move { executor.execute(run_id, req, |_| {}).await });
        tokio::time::sleep(Duration::from_millis(500)).await;
        let canceled = f.executor.cancel(&id).await;
        let response =
            tokio::time::timeout(Duration::from_secs(20), task).await.expect("response after cancel").unwrap();
        (canceled, response)
    });
    (canceled, response, started.elapsed())
}

/// Polls `sql` (a count) until it is 0, for up to 2 s.
fn wait_for_zero(f: &Fixture, database: &str, sql: &str) {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let count = scalar(f, database, sql);
        if count == "0" {
            return;
        }
        assert!(Instant::now() < deadline, "still {count} active after cancel: {sql}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

// ---------------------------------------------------------------------------------------------
// PostgreSQL
// ---------------------------------------------------------------------------------------------

#[test]
#[ignore = "needs DBX_GPUI_TEST_PG_URL (local PostgreSQL container)"]
fn pg_cancel_stops_long_query() {
    let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
    let f = fixture(&url);
    let database = default_database(&f);
    let (canceled, response, elapsed) = run_and_cancel(&f, &database, "select pg_sleep(30)");
    assert_eq!(canceled, Ok(true));
    assert!(elapsed < Duration::from_secs(15), "the query stopped early: {elapsed:?}");
    let failure = first_failure(&response.outcome).expect("the cancel error");
    assert!(failure.error.is_some() || !failure.raw.is_empty());
    wait_for_zero(
        &f,
        &database,
        "select count(*) from pg_stat_activity where state = 'active' and query like '%pg_sleep(30)%' and pid <> pg_backend_pid()",
    );
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_PG_URL (local PostgreSQL container)"]
fn pg_syntax_error_reads_like_tauri() {
    let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
    let f = fixture(&url);
    let database = default_database(&f);
    let response = run(&f, request("syntax-tab", &database, "selec 1"));
    let failure = first_failure(&response.outcome).expect("a failure");
    let error = failure.error.expect("a structured BackendError");
    let text = translate_structured_backend_error(&english, &error, Some(&failure.raw));
    // Summary from the message key, a blank line, then the server's detail.
    let summary = english(error.message_key(), &[]);
    let (head, detail) = text.split_once("\n\n").expect("summary, blank line, detail");
    assert!(!head.is_empty());
    if !summary.starts_with("backendErrors.") && error.message_params().is_empty() {
        assert_eq!(head, summary);
    }
    assert!(detail.to_lowercase().contains("syntax error"), "{text}");
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_PG_URL (local PostgreSQL container)"]
fn pg_manual_txn_commit_and_rollback() {
    let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
    let f = fixture(&url);
    let database = default_database(&f);
    let _cleanup = Cleanup(Box::new(|| {
        let _ = block(dbx_app::query::execute_query(
            &f.services.state,
            dbx_app::query::ExecuteQueryRequest {
                connection_id: "c1".into(),
                database: database.clone(),
                sql: "drop schema if exists dbx_p24_txn cascade".into(),
                ..Default::default()
            },
        ));
    }));
    exec(&f, &database, "drop schema if exists dbx_p24_txn cascade");
    exec(&f, &database, "create schema dbx_p24_txn");
    exec(&f, &database, "create table dbx_p24_txn.t (x int)");
    let count = |x: i32| scalar(&f, &database, &format!("select count(*) from dbx_p24_txn.t where x = {x}"));

    for (x, commit) in [(1, true), (2, false)] {
        let mut req = request("txn-tab", &database, &format!("insert into dbx_p24_txn.t values ({x})"));
        req.txn = TxnMode::Manual { session: None };
        let response = run(&f, req);
        assert!(first_failure(&response.outcome).is_none(), "{:?}", response.outcome);
        let session = response.txn_session.clone().expect("a manual transaction session");
        assert_eq!(count(x), "0", "an uncommitted row is not visible from a second connection");
        if commit {
            block(f.executor.commit(&session)).expect("commit");
            assert_eq!(count(x), "1");
        } else {
            block(f.executor.rollback(&session)).expect("rollback");
            assert_eq!(count(x), "0", "a rolled back row is gone");
        }
    }
}

/// The production-guard bypass of the P2.4 final review: a tab in manual mode moves to another
/// database but still sends its open session. The executor must not run the SQL in the old
/// database's transaction: it rolls that one back and begins a new one where the SQL is aimed.
#[test]
#[ignore = "needs DBX_GPUI_TEST_PG_URL (local PostgreSQL container)"]
fn pg_manual_session_does_not_follow_a_target_change() {
    let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
    let f = fixture(&url);
    let database = default_database(&f);
    let _cleanup = Cleanup(Box::new(|| {
        for sql in ["drop schema if exists dbx_p24_move cascade", "drop database if exists dbx_p24_other with (force)"]
        {
            let _ = block(dbx_app::query::execute_query(
                &f.services.state,
                dbx_app::query::ExecuteQueryRequest {
                    connection_id: "c1".into(),
                    database: database.clone(),
                    sql: sql.into(),
                    ..Default::default()
                },
            ));
        }
    }));
    exec(&f, &database, "drop database if exists dbx_p24_other with (force)");
    exec(&f, &database, "create database dbx_p24_other");
    exec(&f, &database, "drop schema if exists dbx_p24_move cascade");
    exec(&f, &database, "create schema dbx_p24_move");
    exec(&f, &database, "create table dbx_p24_move.t (x int)");

    let mut write = request("move-tab", &database, "insert into dbx_p24_move.t values (1)");
    write.txn = TxnMode::Manual { session: None };
    let first = run(&f, write);
    assert!(first_failure(&first.outcome).is_none(), "{:?}", first.outcome);
    let old_session = first.txn_session.clone().expect("a manual transaction on the first database");

    let mut moved = request("move-tab", "dbx_p24_other", "select current_database()");
    moved.txn = TxnMode::Manual { session: Some(old_session.clone()) };
    let second = run(&f, moved);
    assert!(first_failure(&second.outcome).is_none(), "{:?}", second.outcome);
    let new_session = second.txn_session.clone().expect("a transaction on the new database");
    assert_ne!(new_session, old_session, "the old database's session is not reused");
    let ran_on = match &second.outcome {
        Ok(results) => match results[0].result.rows.cell(0, 0) {
            Some(dbx_gpui::grid::CellRef::Str(text)) => Some(text.to_string()),
            _ => None,
        },
        Err(_) => None,
    };
    assert_eq!(ran_on.as_deref(), Some("dbx_p24_other"), "the SQL ran where the tab points");

    assert!(
        block(f.executor.commit(&old_session)).is_err(),
        "the old transaction was rolled back, it cannot be committed"
    );
    assert_eq!(scalar(&f, &database, "select count(*) from dbx_p24_move.t"), "0", "the uncommitted insert is gone");
    let _ = block(f.executor.rollback(&new_session));
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_PG_URL (local PostgreSQL container)"]
fn pg_notice_lands_in_messages() {
    let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
    let f = fixture(&url);
    let database = default_database(&f);
    let response = run(&f, request("notice-tab", &database, "do $$ begin raise notice 'hi'; end $$"));
    let results = match &response.outcome {
        Ok(results) => results,
        Err(error) => panic!("{error:?}"),
    };
    assert!(
        results.iter().any(|result| result.result.messages.iter().any(|message| message.message.contains("hi"))),
        "{:?}",
        results.iter().map(|result| &result.result.messages).collect::<Vec<_>>()
    );
}

// ---------------------------------------------------------------------------------------------
// MySQL
// ---------------------------------------------------------------------------------------------

#[test]
#[ignore = "needs DBX_GPUI_TEST_MYSQL_URL (local MySQL container)"]
fn mysql_cancel_stops_long_query() {
    let Some(url) = server_url("DBX_GPUI_TEST_MYSQL_URL") else { return };
    let f = fixture(&url);
    let database = default_database(&f);
    let (canceled, _response, elapsed) = run_and_cancel(&f, &database, "select sleep(30)");
    assert_eq!(canceled, Ok(true));
    assert!(elapsed < Duration::from_secs(15), "the query stopped early: {elapsed:?}");
    wait_for_zero(
        &f,
        &database,
        "select count(*) from information_schema.processlist where command = 'Query' and info like '%sleep(30)%' and id <> connection_id()",
    );
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_MYSQL_URL (local MySQL container)"]
fn mysql_multi_statement_with_use() {
    let Some(url) = server_url("DBX_GPUI_TEST_MYSQL_URL") else { return };
    let f = fixture(&url);
    let database = default_database(&f);
    let _cleanup = Cleanup(Box::new(|| {
        let _ = block(dbx_app::query::execute_query(
            &f.services.state,
            dbx_app::query::ExecuteQueryRequest {
                connection_id: "c1".into(),
                database: database.clone(),
                sql: "drop database if exists dbx_p24_mysql".into(),
                ..Default::default()
            },
        ));
    }));
    exec(&f, &database, "drop database if exists dbx_p24_mysql");
    exec(&f, &database, "create database dbx_p24_mysql");

    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    let response = block(f.executor.execute(
        Executor::execution_id(),
        request(
            "use-tab",
            &database,
            "use dbx_p24_mysql; create table t (i int); insert into t values (1), (2); select * from t",
        ),
        move |progress| sink.lock().unwrap().push(progress),
    ));
    let results = match &response.outcome {
        Ok(results) => results,
        Err(error) => panic!("{error:?}"),
    };
    assert_eq!(results.len(), 4, "{:?}", results.iter().map(|r| &r.result.columns).collect::<Vec<_>>());
    assert!(results.iter().all(|result| !result.execution_error));
    assert_eq!(results[3].result.rows.len(), 2);
    assert_eq!(seen.lock().unwrap().len(), 4, "one progress event per statement");
}

// ---------------------------------------------------------------------------------------------
// SQL Server
// ---------------------------------------------------------------------------------------------

#[test]
#[ignore = "needs DBX_GPUI_TEST_MSSQL_URL (local SQL Server container)"]
fn mssql_cancel_stops_long_query() {
    let Some(url) = server_url("DBX_GPUI_TEST_MSSQL_URL") else { return };
    let f = fixture(&url);
    let database = default_database(&f);
    let (canceled, _response, elapsed) = run_and_cancel(&f, &database, "waitfor delay '00:00:30'");
    assert_eq!(canceled, Ok(true));
    assert!(elapsed < Duration::from_secs(15), "the query stopped early: {elapsed:?}");
    wait_for_zero(&f, &database, "select count(*) from sys.dm_exec_requests where command = 'WAITFOR'");
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_MSSQL_URL (local SQL Server container)"]
fn mssql_go_batches() {
    let Some(url) = server_url("DBX_GPUI_TEST_MSSQL_URL") else { return };
    let f = fixture(&url);
    let database = default_database(&f);
    let response = run(&f, request("go-tab", &database, "select 1 as a\nGO\nselect 2 as b"));
    let results = match &response.outcome {
        Ok(results) => results,
        Err(error) => panic!("{error:?}"),
    };
    assert_eq!(results.len(), 2, "{:?}", results.iter().map(|r| &r.result.columns).collect::<Vec<_>>());
    assert_eq!(results[0].result.columns, vec!["a".to_string()]);
    assert_eq!(results[1].result.columns, vec!["b".to_string()]);
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_MSSQL_URL (local SQL Server container)"]
fn mssql_print_message_result_is_flagged() {
    let Some(url) = server_url("DBX_GPUI_TEST_MSSQL_URL") else { return };
    let f = fixture(&url);
    let database = default_database(&f);
    let response = run(&f, request("print-tab", &database, "print 'hello'"));
    let results = match &response.outcome {
        Ok(results) => results,
        Err(error) => panic!("{error:?}"),
    };
    assert!(results.iter().any(|result| result.server_message), "no result carries server_message");
}

// ---------------------------------------------------------------------------------------------
// P2.8 Task 8: Preview changes and SQL Server `@name` parameters
// ---------------------------------------------------------------------------------------------

/// A single-table UPDATE preview built with the target columns: each new-value column follows its
/// original column (`QE:1584-1596`), and running the preview writes nothing.
#[test]
#[ignore = "needs DBX_GPUI_TEST_PG_URL (local PostgreSQL container)"]
fn pg_preview_changes_update_interleaves_columns() {
    let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
    let f = fixture(&url);
    let database = default_database(&f);
    exec(&f, &database, "DROP SCHEMA IF EXISTS dbx_p28_preview CASCADE");
    exec(&f, &database, "CREATE SCHEMA dbx_p28_preview");
    let _cleanup = Cleanup(Box::new(|| exec(&f, &database, "DROP SCHEMA IF EXISTS dbx_p28_preview CASCADE")));
    exec(&f, &database, "CREATE TABLE dbx_p28_preview.t(id int primary key, a text, b text)");
    exec(&f, &database, "INSERT INTO dbx_p28_preview.t VALUES (1, 'x', 'y')");

    let sql = "UPDATE dbx_p28_preview.t SET b = 'z' WHERE id = 1";
    let options = |columns| dbx_core::dml_preview_sql::DmlChangePreviewSqlOptions {
        sql: sql.into(),
        database_type: Some("postgres".into()),
        identifier_quote: Some("\"".into()),
        columns,
    };
    let first = dbx_core::dml_preview_sql::build_dml_change_preview_sql(options(None)).expect("preview");
    assert_eq!(first.tables.len(), 1);
    let table = first.tables[0].table.clone().expect("target table");
    let columns =
        block(dbx_core::schema::get_columns_core(&f.services.state, "c1", &database, "dbx_p28_preview", &table))
            .expect("columns")
            .into_iter()
            .map(|column| column.name)
            .collect::<Vec<_>>();
    assert_eq!(columns, ["id", "a", "b"]);
    let preview = dbx_core::dml_preview_sql::build_dml_change_preview_sql(options(Some(columns))).expect("preview");
    let response = run(&f, request("preview-tab", &database, &preview.sql));
    let results = response.outcome.as_ref().expect("the preview runs");
    let names = &results.last().expect("a result").result.columns;
    let b = names.iter().position(|name| name == "b").expect("b");
    assert!(names.get(b + 1).is_some_and(|name| name.contains('b')), "the new b follows b: {names:?}");
    assert_eq!(scalar(&f, &database, "SELECT b FROM dbx_p28_preview.t WHERE id = 1"), "y", "nothing was written");
}

/// `@name` placeholders on SQL Server: a declared variable is native, an undeclared one is a
/// parameter, and the substituted SQL round-trips.
#[test]
#[ignore = "needs DBX_GPUI_TEST_MSSQL_URL (local SQL Server container)"]
fn mssql_at_name_parameter_round_trip() {
    use dbx_gpui::sql::parameters::{extract_parameters, substitute_parameters, ParamKind, ParamValue};
    let Some(url) = server_url("DBX_GPUI_TEST_MSSQL_URL") else { return };
    let f = fixture(&url);
    let database = f.config.database.clone().filter(|d| !d.is_empty()).unwrap_or_else(|| "master".into());
    let db = dbx_gpui::sql::completion::parse_database_type("sqlserver");
    let sql = "DECLARE @local INT = 40;\nSELECT @local + @offset AS v";
    let parameters = extract_parameters(sql, db, None);
    assert_eq!(parameters.iter().map(|p| p.key.as_str()).collect::<Vec<_>>(), ["offset"]);
    let resolved = substitute_parameters(sql, &[("offset".into(), ParamValue::new(ParamKind::Number, "2"))], db, None);
    assert_eq!(resolved, "DECLARE @local INT = 40;\nSELECT @local + 2 AS v");
    let response = run(&f, request("mssql-param-tab", &database, &resolved));
    let results = response.outcome.as_ref().expect("the SQL runs");
    let last = results.last().expect("a result");
    assert_eq!(last.result.rows.value(0, 0), Some(serde_json::json!(42)));
}
