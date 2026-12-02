//! Result-grid display rules against real servers (P2.5 Task 3): exact big integers, right
//! alignment by column type and type kinds of real columns. All `#[ignore]`: they read
//! `DBX_GPUI_TEST_PG_URL`, `DBX_GPUI_TEST_MYSQL_URL` and `DBX_GPUI_TEST_MSSQL_URL` (throwaway
//! containers on 127.0.0.1) and skip when one is unset.
//!
//! A test that creates objects uses `dbx_p25_<test>` and drops it again, also when an assertion
//! fails.

use std::sync::{Arc, Mutex};

use dbx_core::db::QueryResult;
use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connections::form::{ConnectionForm, GlobalTimeouts};
use dbx_gpui::connections::submit::connection_config_for_submit;
use dbx_gpui::grid::{
    cell_text_for_ref, is_numeric_column_type, resolve_type_kind, CompactResult, TypeKind, CELL_MAX_CHARS,
};
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services::{self, Services};
use tempfile::TempDir;

const GLOBAL: GlobalTimeouts = GlobalTimeouts { connect_secs: 10, query_secs: 60 };

struct Fixture {
    _dir: TempDir,
    services: Services,
    config: ConnectionConfig,
}

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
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
    Fixture { _dir: dir, services, config }
}

fn default_database(f: &Fixture, fallback: &str) -> String {
    f.config.database.clone().filter(|database| !database.is_empty()).unwrap_or_else(|| fallback.to_string())
}

fn query(f: &Fixture, database: &str, sql: &str) -> QueryResult {
    block(dbx_app::query::execute_query(
        &f.services.state,
        dbx_app::query::ExecuteQueryRequest {
            connection_id: "c1".into(),
            database: database.into(),
            sql: sql.into(),
            ..Default::default()
        },
    ))
    .unwrap_or_else(|error| panic!("{sql}: {:?}", error.detail().unwrap_or(error.code())))
}

/// The grid's view of one cell: (text, right-aligned under the default `numericColumnRightAlign`,
/// type kind), from the same functions the grid paints with.
fn grid_cell(result: &CompactResult, db: DatabaseType, row: usize, col: usize) -> (String, bool, TypeKind) {
    let column_type = result.column_types.get(col).map(String::as_str).filter(|ty| !ty.trim().is_empty());
    let cell = result.rows.cell(row, col).expect("cell");
    let text = cell_text_for_ref(cell, column_type, CELL_MAX_CHARS).to_string();
    (text, is_numeric_column_type(column_type), resolve_type_kind(column_type, Some(db)))
}

struct Cleanup<'a>(Box<dyn FnMut() + 'a>);

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        (self.0)();
    }
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_PG_URL (local PostgreSQL container)"]
fn pg_bigint_above_2_53_shows_exact() {
    let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
    let f = fixture(&url);
    let database = default_database(&f, "postgres");
    let result = CompactResult::from(query(
        &f,
        &database,
        r#"select 9007199254740993::bigint as id, '{"n": 9007199254740993}'::jsonb as j"#,
    ));
    let (id, right, kind) = grid_cell(&result, DatabaseType::Postgres, 0, 0);
    assert_eq!(id, "9007199254740993");
    assert!(right, "bigint is right-aligned");
    assert_eq!(kind, TypeKind::Integer);
    // The PostgreSQL driver hands a jsonb cell over as text, which Tauri's transport leaves as it is
    // (it only quotes unsafe integers it finds as JSON numbers, `JsSafeCell`): the digits stay exact.
    let (json, _, _) = grid_cell(&result, DatabaseType::Postgres, 0, 1);
    assert_eq!(json, r#"{"n":9007199254740993}"#);
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_MYSQL_URL (local MySQL container)"]
fn mysql_bigint_string_is_exact_and_right_aligned() {
    let Some(url) = server_url("DBX_GPUI_TEST_MYSQL_URL") else { return };
    let f = fixture(&url);
    let database = default_database(&f, "mysql");
    let result = CompactResult::from(query(&f, &database, "select cast(9007199254740993 as signed) as id"));
    let (id, right, kind) = grid_cell(&result, DatabaseType::Mysql, 0, 0);
    assert_eq!(id, "9007199254740993");
    // The value may arrive as a string; the column type decides the alignment (`DG:2013-2017`).
    assert!(right, "BIGINT is right-aligned: {:?}", result.column_types);
    assert_eq!(kind, TypeKind::Integer);
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_MSSQL_URL (local SQL Server container)"]
fn mssql_bigint_is_exact() {
    let Some(url) = server_url("DBX_GPUI_TEST_MSSQL_URL") else { return };
    let f = fixture(&url);
    let database = default_database(&f, "master");
    let result = CompactResult::from(query(&f, &database, "select cast(9007199254740993 as bigint) as id"));
    let (id, right, kind) = grid_cell(&result, DatabaseType::SqlServer, 0, 0);
    assert_eq!(id, "9007199254740993");
    assert!(right, "bigint is right-aligned: {:?}", result.column_types);
    assert_eq!(kind, TypeKind::Integer);
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_PG_URL (local PostgreSQL container)"]
fn pg_type_kinds_from_real_columns() {
    let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
    let f = fixture(&url);
    let database = default_database(&f, "postgres");
    let schema = "dbx_p25_pg_type_kinds_from_real_columns";
    query(&f, &database, &format!("drop schema if exists {schema} cascade"));
    query(&f, &database, &format!("create schema {schema}"));
    let _cleanup = Cleanup(Box::new(|| {
        let _ = block(dbx_app::query::execute_query(
            &f.services.state,
            dbx_app::query::ExecuteQueryRequest {
                connection_id: "c1".into(),
                database: database.clone(),
                sql: format!("drop schema if exists {schema} cascade"),
                ..Default::default()
            },
        ));
    }));
    query(
        &f,
        &database,
        &format!(
            "create table {schema}.kinds (a int4, b numeric(10,2), c text, d bool, e timestamptz, f jsonb, g uuid, h bytea, i point)"
        ),
    );
    query(
        &f,
        &database,
        &format!(
            "insert into {schema}.kinds values (1, 2.50, 'x', true, now(), '{{}}', gen_random_uuid(), '\\x01', point(1, 2))"
        ),
    );
    let result = CompactResult::from(query(&f, &database, &format!("select * from {schema}.kinds")));
    let kinds: Vec<TypeKind> =
        (0..result.columns.len()).map(|col| grid_cell(&result, DatabaseType::Postgres, 0, col).2).collect();
    assert_eq!(
        kinds,
        vec![
            TypeKind::Integer,
            TypeKind::Numeric,
            TypeKind::String,
            TypeKind::Boolean,
            TypeKind::Temporal,
            TypeKind::Structured,
            TypeKind::Identifier,
            TypeKind::Binary,
            TypeKind::Spatial,
        ],
        "column types {:?}",
        result.column_types
    );
}

// ---------------------------------------------------------------------------------------------
// Task 8: paging and counting through the executor (`Executor::execute` with `page_offset`,
// `Executor::count`). Nothing is created on the server: the rows come from series and catalogs.
// ---------------------------------------------------------------------------------------------

mod paging {
    use std::sync::Arc;

    use dbx_gpui::connections::connect_flow::{PasswordAnswer, PasswordPrompter};
    use dbx_gpui::query::executor::{ExecuteRequest, ExecuteResponse, Executor, QueryTarget, TxnMode};
    use futures::future::BoxFuture;

    use super::{block, default_database, fixture, query, server_url, Fixture};

    struct NoPrompt;

    impl PasswordPrompter for NoPrompt {
        fn request(&self, _: String, _: String) -> BoxFuture<'static, Option<PasswordAnswer>> {
            Box::pin(async { None })
        }
    }

    fn target(database: &str) -> QueryTarget {
        QueryTarget { connection_id: "c1".into(), database: database.into(), schema: None, catalog: None }
    }

    fn execute(executor: &Executor, database: &str, sql: &str, offset: usize) -> ExecuteResponse {
        let req = ExecuteRequest {
            tab_id: "tab-p25".into(),
            target: target(database),
            sql: sql.into(),
            source_offset: None,
            page_limit: 100,
            page_offset: offset,
            max_rows: Some(100_000),
            global_timeout_secs: 60,
            timeout_inherit: false,
            continue_on_error: false,
            txn: TxnMode::Auto,
        };
        block(executor.execute(Executor::execution_id(), req, |_| {}))
    }

    fn first_column(response: &ExecuteResponse) -> Vec<String> {
        let results = response.outcome.as_ref().unwrap_or_else(|error| panic!("{error:?}"));
        let result = &results[0].result;
        (0..result.rows.len())
            .map(|row| match result.rows.cell(row, 0).expect("cell") {
                dbx_gpui::grid::CellRef::Number(text) | dbx_gpui::grid::CellRef::Str(text) => text.to_string(),
                other => format!("{other:?}"),
            })
            .collect()
    }

    /// Runs `sql` (the first page), then counts it with the plan's `count_sql`.
    fn count_after_run(f: &Fixture, database: &str, sql: &str) -> Option<u64> {
        let executor = Executor::from_services(&f.services, Arc::new(NoPrompt));
        let first = execute(&executor, database, sql, 0);
        let count_sql = first.page.count_sql.clone().unwrap_or_else(|| panic!("no count SQL for {sql}"));
        block(executor.count(&target(database), &count_sql, "tab-p25", None, 60, false)).expect("count")
    }

    /// Runs `sql` on `database` outside any tab session; errors are ignored (cleanup).
    fn exec_quiet(f: &Fixture, database: &str, sql: &str) {
        let _ = block(dbx_app::query::execute_query(
            &f.services.state,
            dbx_app::query::ExecuteQueryRequest {
                connection_id: "c1".into(),
                database: database.into(),
                sql: sql.into(),
                ..Default::default()
            },
        ));
    }

    /// A9: with a manual transaction open the count runs inside it, so it sees the transaction's
    /// own uncommitted rows (`countTabResultRows` with `txnSessionId`, `QS:5571-5573`); a count
    /// aimed at another database is refused instead of leaving the transaction (the production
    /// guard of the P2.4 review: a session never follows a target change).
    #[test]
    #[ignore = "needs DBX_GPUI_TEST_PG_URL (local PostgreSQL container)"]
    fn pg_count_runs_inside_the_manual_transaction() {
        let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
        let f = fixture(&url);
        let database = default_database(&f, "postgres");
        let _cleanup = super::Cleanup(Box::new(|| exec_quiet(&f, &database, "drop table if exists dbx_p25_count_txn")));
        exec_quiet(&f, &database, "drop table if exists dbx_p25_count_txn");
        query(&f, &database, "create table dbx_p25_count_txn (g int)");
        let executor = Executor::from_services(&f.services, Arc::new(NoPrompt));

        let mut insert = ExecuteRequest {
            tab_id: "tab-p25".into(),
            target: target(&database),
            sql: "insert into dbx_p25_count_txn select g from generate_series(1, 150) g".into(),
            source_offset: None,
            page_limit: 100,
            page_offset: 0,
            max_rows: Some(100_000),
            global_timeout_secs: 60,
            timeout_inherit: false,
            continue_on_error: false,
            txn: TxnMode::Manual { session: None },
        };
        let inserted = block(executor.execute(Executor::execution_id(), insert.clone(), |_| {}));
        let session = inserted.txn_session.clone().expect("a manual transaction");
        insert.sql = "select g from dbx_p25_count_txn order by g".into();
        insert.txn = TxnMode::Manual { session: Some(session.clone()) };
        let page = block(executor.execute(Executor::execution_id(), insert, |_| {}));
        let count_sql = page.page.count_sql.clone().expect("a count SQL");

        let inside = block(executor.count(&target(&database), &count_sql, "tab-p25", Some(&session), 60, false));
        assert_eq!(inside, Ok(Some(150)), "the count sees the transaction's own rows");
        let outside = block(executor.count(&target(&database), &count_sql, "tab-p25", None, 60, false));
        assert_eq!(outside, Ok(Some(0)), "outside the transaction the rows are not committed");
        let elsewhere = block(executor.count(&target("template1"), &count_sql, "tab-p25", Some(&session), 60, false));
        assert!(elsewhere.is_err(), "a count on another database never runs in this transaction");

        block(executor.rollback(&session)).expect("rollback");
    }

    /// A9: a SQL Server count over a local temp table runs on the tab's own session, where the
    /// table lives (`sql_server_count_uses_local_temp_table`, `tabClientSessionId`, `QS:200-202`).
    #[test]
    #[ignore = "needs DBX_GPUI_TEST_MSSQL_URL (local SQL Server container)"]
    fn mssql_count_over_a_local_temp_table() {
        let Some(url) = server_url("DBX_GPUI_TEST_MSSQL_URL") else { return };
        let f = fixture(&url);
        let database = default_database(&f, "master");
        let executor = Executor::from_services(&f.services, Arc::new(NoPrompt));
        let sql = "select top 150 object_id into #dbx_p25_count from sys.all_objects; select object_id from #dbx_p25_count order by object_id";
        let first = execute(&executor, &database, sql, 0);
        let count_sql = first.page.count_sql.clone().unwrap_or_else(|| "select count(*) from #dbx_p25_count".into());
        assert_eq!(block(executor.count(&target(&database), &count_sql, "tab-p25", None, 60, false)), Ok(Some(150)));
    }

    /// The page re-runs the statement through the planner: page 2 holds the rows a direct
    /// `offset 100 limit 100` returns (the session continuation itself is not observable here).
    #[test]
    #[ignore = "needs DBX_GPUI_TEST_PG_URL (local PostgreSQL container)"]
    fn pg_page_two_matches_the_offset_query() {
        let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
        let f = fixture(&url);
        let database = default_database(&f, "postgres");
        let executor = Executor::from_services(&f.services, Arc::new(NoPrompt));
        let sql = "select g from generate_series(1, 250) g order by g";
        let page_two = execute(&executor, &database, sql, 100);
        let direct = execute(&executor, &database, &format!("{sql} offset 100 limit 100"), 0);
        assert_eq!(first_column(&page_two), first_column(&direct));
        assert_eq!(first_column(&page_two).first().map(String::as_str), Some("101"));
    }

    #[test]
    #[ignore = "needs DBX_GPUI_TEST_PG_URL (local PostgreSQL container)"]
    fn pg_count_total_rows() {
        let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
        let f = fixture(&url);
        let database = default_database(&f, "postgres");
        assert_eq!(count_after_run(&f, &database, "select g from generate_series(1, 250) g order by g"), Some(250));
    }

    #[test]
    #[ignore = "needs DBX_GPUI_TEST_MYSQL_URL (local MySQL container)"]
    fn mysql_count_total_rows() {
        let Some(url) = server_url("DBX_GPUI_TEST_MYSQL_URL") else { return };
        let f = fixture(&url);
        let database = default_database(&f, "mysql");
        let sql =
            "with recursive s(i) as (select 1 union all select i + 1 from s where i < 250) select i from s order by i";
        assert_eq!(count_after_run(&f, &database, sql), Some(250));
    }

    #[test]
    #[ignore = "needs DBX_GPUI_TEST_MSSQL_URL (local SQL Server container)"]
    fn mssql_count_total_rows() {
        let Some(url) = server_url("DBX_GPUI_TEST_MSSQL_URL") else { return };
        let f = fixture(&url);
        let database = default_database(&f, "master");
        let expected = query(&f, &database, "select count(*) from sys.all_objects");
        let expected = expected.rows[0][0].as_u64().or_else(|| expected.rows[0][0].as_str()?.parse().ok());
        assert_eq!(
            count_after_run(&f, &database, "select object_id from sys.all_objects order by object_id"),
            expected
        );
    }
}
