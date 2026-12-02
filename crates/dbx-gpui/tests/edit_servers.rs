//! Table-data pages against real servers (P2.6 Task 2). All `#[ignore]`: they read
//! `DBX_GPUI_TEST_PG_URL`, `DBX_GPUI_TEST_MYSQL_URL` and `DBX_GPUI_TEST_MSSQL_URL`, refuse any host
//! other than `127.0.0.1` / `localhost` ([`local_url`]), and skip with a message when one is unset.
//!
//! Each test creates `dbx_p26_<test>` and drops it again, also when an assertion fails.

use std::sync::{Arc, Mutex};

use dbx_core::models::connection::DatabaseType;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connections::connect_flow::{PasswordAnswer, PasswordPrompter};
use dbx_gpui::connections::form::{ConnectionForm, GlobalTimeouts};
use dbx_gpui::connections::submit::connection_config_for_submit;
use dbx_gpui::grid::CompactResult;
use dbx_gpui::query::executor::{ExecuteRequest, Executor, QueryTarget, TableDataPage, TxnMode};
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services::{self, Services};
use dbx_gpui::table_data::keyset::{next_request, window_for};
use dbx_gpui::table_data::sql::{build_page_sql, keyset_key, PageCursor, PageRequest, TableSelectInput};
use dbx_gpui::table_data::{TableMeta, TableMetaCache, TableMetaRequest};
use futures::future::BoxFuture;
use serde_json::json;
use tempfile::TempDir;

const GLOBAL: GlobalTimeouts = GlobalTimeouts { connect_secs: 10, query_secs: 60 };

struct NoPrompt;

impl PasswordPrompter for NoPrompt {
    fn request(&self, _: String, _: String) -> BoxFuture<'static, Option<PasswordAnswer>> {
        Box::pin(async { None })
    }
}

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

/// The host of a connection URL (`scheme://user:pass@host:port/db`).
fn url_host(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split(['/', '?', ';']).next()?;
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    let host = host_port
        .strip_prefix('[')
        .and_then(|v6| v6.split_once(']'))
        .map_or_else(|| host_port.split(':').next().unwrap_or(host_port), |(host, _)| host);
    Some(host)
}

/// The server URL in `var`, only when it points at this machine.
fn local_url(var: &str) -> Option<String> {
    let url = match std::env::var(var) {
        Ok(url) if !url.trim().is_empty() => url,
        _ => {
            eprintln!("skipped: {var} is not set");
            return None;
        }
    };
    match url_host(&url) {
        Some("127.0.0.1" | "localhost") => Some(url),
        other => panic!("{var} must point at 127.0.0.1 or localhost, not {other:?}"),
    }
}

#[test]
fn local_url_guard_accepts_only_this_machine() {
    assert_eq!(url_host("postgres://postgres:pw@127.0.0.1:55432/postgres"), Some("127.0.0.1"));
    assert_eq!(url_host("mysql://root:pw@localhost:53306"), Some("localhost"));
    assert_eq!(url_host("sqlserver://sa:pw@db.example.com:1433;database=x"), Some("db.example.com"));
    assert_eq!(url_host("postgres://u@[::1]:5432/x"), Some("::1"));
}

struct Fixture {
    _dir: TempDir,
    services: Services,
    executor: Executor,
    database: String,
}

fn fixture(url: &str, fallback_database: &str) -> Fixture {
    let dir = tempfile::tempdir().expect("temp data dir");
    let store: Arc<Mutex<dyn SecretStore>> = Arc::new(Mutex::new(MemorySecretStore::default()));
    let services = services::open_with_secrets(AppPaths::at(dir.path().join("data")), store).expect("services");
    let mut form = ConnectionForm::new_default(GLOBAL, false);
    form.url_input = url.to_string();
    form.apply_url().unwrap_or_else(|error| panic!("the URL does not parse: {error}"));
    let mut random = || 7u32;
    let config = connection_config_for_submit(&form, "c1", &mut random).expect("submit").config;
    block(services.connections().upsert(config.clone())).expect("save connection");
    let executor = Executor::from_services(&services, Arc::new(NoPrompt));
    let database = config.database.clone().filter(|db| !db.is_empty()).unwrap_or_else(|| fallback_database.into());
    Fixture { _dir: dir, services, executor, database }
}

fn exec(f: &Fixture, sql: &str) {
    block(dbx_app::query::execute_query(
        &f.services.state,
        dbx_app::query::ExecuteQueryRequest {
            connection_id: "c1".into(),
            database: f.database.clone(),
            sql: sql.into(),
            ..Default::default()
        },
    ))
    .unwrap_or_else(|error| panic!("{sql}: {:?}", error.detail().unwrap_or(error.code())));
}

/// Drops the test table when the test ends, also on a failed assertion.
/// (fixture, database the drop runs on, drop SQL).
struct DropGuard<'a>(&'a Fixture, String, String);

impl Drop for DropGuard<'_> {
    fn drop(&mut self) {
        let _ = block(dbx_app::query::execute_query(
            &self.0.services.state,
            dbx_app::query::ExecuteQueryRequest {
                connection_id: "c1".into(),
                database: self.1.clone(),
                sql: self.2.clone(),
                ..Default::default()
            },
        ));
    }
}

fn meta(f: &Fixture, db: DatabaseType, schema: &str, table: &str) -> Arc<TableMeta> {
    let cache = TableMetaCache::new();
    let request = TableMetaRequest {
        connection_id: "c1".into(),
        database: f.database.clone(),
        schema: schema.into(),
        table_name: table.into(),
        table_type: Some("TABLE".into()),
        db_type: Some(db),
        driver_profile: Some(db.as_str().into()),
        catalog: None,
    };
    block(cache.load(&f.services, request)).expect("metadata").0
}

fn page(f: &Fixture, sql: &str, request: &PageRequest, keys: &[String]) -> Arc<CompactResult> {
    let req = ExecuteRequest {
        tab_id: "p26".into(),
        target: QueryTarget { connection_id: "c1".into(), database: f.database.clone(), schema: None, catalog: None },
        sql: sql.into(),
        source_offset: None,
        page_limit: request.limit,
        page_offset: request.offset,
        max_rows: None,
        global_timeout_secs: 60,
        timeout_inherit: false,
        continue_on_error: false,
        txn: TxnMode::Auto,
    };
    let mut response = block(f.executor.execute_table_data(
        Executor::execution_id(),
        req,
        TableDataPage { key_columns: keys.to_vec() },
    ));
    let results = std::mem::replace(&mut response.outcome, Ok(Vec::new())).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    results.into_iter().next().expect("a result").result
}

fn first_id(result: &CompactResult) -> serde_json::Value {
    // MySQL hands integers over as text (`"1"`): compare them as numbers.
    let value = result.rows.cell(0, 0).map(|cell| cell.to_value()).unwrap_or_default();
    match value.as_str().and_then(|text| text.parse::<i64>().ok()) {
        Some(number) => json!(number),
        None => value,
    }
}

/// Runs page one, Next and Previous of a 250-row table and checks the rows.
fn keyset_round_trip(f: &Fixture, db: DatabaseType, meta: &TableMeta) -> String {
    let input = TableSelectInput {
        db_type: Some(db),
        driver_profile: None,
        identifier_quote: None,
        meta,
        include_database_name: false,
        where_input: None,
        order_by: None,
    };
    let key = keyset_key(Some(db), None, None, meta).expect("a keyset key");
    let first = PageRequest::offset(0, 100);
    let sql = build_page_sql(&input, Some(&key), &first);
    let one = page(f, &sql, &first, &meta.primary_keys);
    assert_eq!(first_id(&one).as_i64(), Some(1), "{sql}");
    let window = window_for(&one, Some(&key), first);
    let next = next_request(Some(&window), 100, 100, true);
    // MySQL reads an `int` key as text, and the cursor carries the cell as read.
    let last_key = if db == DatabaseType::Mysql { json!("100") } else { json!(100) };
    assert_eq!(next.cursor, PageCursor::After(vec![last_key]));
    let next_sql = build_page_sql(&input, Some(&key), &next);
    let two = page(f, &next_sql, &next, &meta.primary_keys);
    assert_eq!(first_id(&two).as_i64(), Some(101), "{next_sql}");
    let window = window_for(&two, Some(&key), next);
    let back = next_request(Some(&window), 0, 100, true);
    assert_eq!(back.cursor, PageCursor::Offset, "page one goes by offset");
    let previous = PageRequest { offset: 0, limit: 100, cursor: PageCursor::Before(vec![json!(101)]) };
    let previous_sql = build_page_sql(&input, Some(&key), &previous);
    let again = page(f, &previous_sql, &previous, &meta.primary_keys);
    assert_eq!(first_id(&again).as_i64(), Some(1), "{previous_sql}");
    assert_eq!(again.rows.len(), 100);
    sql
}

fn insert_250(f: &Fixture, table: &str) {
    let values: Vec<String> = (1..=250).map(|id| format!("({id}, 'n{id}')")).collect();
    exec(f, &format!("INSERT INTO {table} (id, name) VALUES {}", values.join(", ")));
}

/// PostgreSQL: the open SQL is Tauri's `SELECT * FROM "public"."t"` plus the key order, and
/// keyset Next / Previous return the right rows.
#[test]
#[ignore]
fn pg_open_table_matches_tauri_sql() {
    let Some(url) = local_url("DBX_GPUI_TEST_PG_URL") else { return };
    let f = fixture(&url, "postgres");
    exec(&f, "DROP TABLE IF EXISTS public.dbx_p26_open");
    let _guard = DropGuard(&f, f.database.clone(), "DROP TABLE IF EXISTS public.dbx_p26_open".into());
    exec(&f, "CREATE TABLE public.dbx_p26_open (id integer primary key, name text)");
    insert_250(&f, "public.dbx_p26_open");
    let meta = meta(&f, DatabaseType::Postgres, "public", "dbx_p26_open");
    let sql = keyset_round_trip(&f, DatabaseType::Postgres, &meta);
    assert_eq!(sql, r#"SELECT * FROM "public"."dbx_p26_open" ORDER BY "id" ASC LIMIT 100;"#);
}

/// MySQL: the metadata is loaded before the SQL is built (`SO:337-339`), so page one already
/// carries the key order.
#[test]
#[ignore]
fn mysql_open_awaits_meta() {
    let Some(url) = local_url("DBX_GPUI_TEST_MYSQL_URL") else { return };
    let mut f = fixture(&url, "mysql");
    exec(&f, "CREATE DATABASE IF NOT EXISTS dbx_p26_mysql");
    let home = std::mem::replace(&mut f.database, "dbx_p26_mysql".into());
    let _guard = DropGuard(&f, home, "DROP DATABASE IF EXISTS dbx_p26_mysql".into());
    exec(&f, "CREATE TABLE dbx_p26_open (id int primary key, name varchar(20))");
    insert_250(&f, "dbx_p26_open");
    // MySQL has no schema level: the table meta carries none, and the SQL stays unqualified.
    let meta = meta(&f, DatabaseType::Mysql, "", "dbx_p26_open");
    assert_eq!(meta.primary_keys, ["id"]);
    let sql = keyset_round_trip(&f, DatabaseType::Mysql, &meta);
    assert_eq!(sql, "SELECT * FROM `dbx_p26_open` ORDER BY `id` ASC LIMIT 100;");
}

/// SQL Server: page one is `SELECT TOP (n)`; Previous uses the expanded form inside a derived table.
#[test]
#[ignore]
fn mssql_open_uses_top() {
    let Some(url) = local_url("DBX_GPUI_TEST_MSSQL_URL") else { return };
    let mut f = fixture(&url, "master");
    exec(&f, &mssql_force_drop("dbx_p26_mssql"));
    exec(&f, "CREATE DATABASE dbx_p26_mssql");
    let home = std::mem::replace(&mut f.database, "dbx_p26_mssql".into());
    let _drop = DropGuard(&f, home, mssql_force_drop("dbx_p26_mssql"));
    exec(&f, "CREATE TABLE dbo.dbx_p26_open (id int primary key, name nvarchar(20))");
    insert_250(&f, "dbo.dbx_p26_open");
    let meta = meta(&f, DatabaseType::SqlServer, "dbo", "dbx_p26_open");
    let sql = keyset_round_trip(&f, DatabaseType::SqlServer, &meta);
    assert_eq!(sql, "SELECT TOP (100) [id], [name] FROM [dbo].[dbx_p26_open] ORDER BY [id] ASC");
}

// ---------------------------------------------------------------- P2.6 Task 6: commit / rollback

use dbx_core::data_grid_sql::DataGridSavePreparation;
use dbx_gpui::grid::edit::pending::{PendingChanges, RowRef};
use dbx_gpui::grid::edit::save::{exec_path, prepare_on_runtime, ExecPath};
use dbx_gpui::grid::edit::save_options::build_save_options;
use serde_json::Value;

fn target(f: &Fixture) -> QueryTarget {
    QueryTarget { connection_id: "c1".into(), database: f.database.clone(), schema: None, catalog: None }
}

/// The rows of `sql`.
fn rows(f: &Fixture, sql: &str) -> Vec<Vec<Value>> {
    block(dbx_app::query::execute_query(
        &f.services.state,
        dbx_app::query::ExecuteQueryRequest {
            connection_id: "c1".into(),
            database: f.database.clone(),
            sql: sql.into(),
            ..Default::default()
        },
    ))
    .unwrap_or_else(|error| panic!("{sql}: {:?}", error.detail().unwrap_or(error.code())))
    .rows
}

/// The grid's page of `sql` (compact, as the grid holds it).
fn grid_page(f: &Fixture, sql: &str) -> Arc<CompactResult> {
    page(f, sql, &PageRequest::offset(0, 100), &[])
}

/// `prepare_data_grid_save_for_driver_profile` over the options the grid builds.
fn prepare(
    db: DatabaseType,
    meta: &TableMeta,
    result: &CompactResult,
    pending: &PendingChanges,
) -> DataGridSavePreparation {
    let options = build_save_options(meta, Some(db), None, result, None, pending);
    let prepared = block(prepare_on_runtime(options, Some(db.as_str().into()))).expect("prepare");
    assert_eq!(prepared.validation_error, None);
    prepared
}

/// The execute step with the path `saveChanges` picks.
fn execute(f: &Fixture, prepared: &DataGridSavePreparation, txn: Option<&str>) -> Result<i64, String> {
    let path = exec_path(txn, true, prepared.statements.len());
    block(f.executor.execute_grid_save(
        &target(f),
        true,
        prepared.statements.clone(),
        prepared.execution_schema.clone(),
        path,
    ))
}

/// The row whose first cell is `id`.
fn row_of(result: &CompactResult, id: i64) -> u32 {
    (0..result.rows.len())
        .find(|&row| {
            let value = result.rows.cell(row, 0).map(|cell| cell.to_value());
            value.as_ref().and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|text| text.parse().ok())))
                == Some(id)
        })
        .unwrap_or_else(|| panic!("no row {id}")) as u32
}

/// Commit outside a transaction, then an edit inside a manual transaction that is rolled back:
/// the first stays, the second is gone. `table` has `(id, name)` with ids 1..=3.
fn commit_and_rollback(f: &Fixture, db: DatabaseType, meta: &TableMeta, select: &str, table: &str) {
    let result = grid_page(f, select);
    let mut pending = PendingChanges::new();
    pending.set_cell(RowRef::Source(row_of(&result, 1)), 1, json!("committed"), &json!("n1"));
    pending.delete_rows(&[RowRef::Source(row_of(&result, 3))]);
    let prepared = prepare(db, meta, &result, &pending);
    assert_eq!(prepared.statements.len(), 2, "{:?}", prepared.statements);
    assert_eq!(exec_path(None, true, 2), ExecPath::Transaction);
    execute(f, &prepared, None).expect("commit");
    assert_eq!(rows(f, &format!("SELECT name FROM {table} WHERE id = 1")), vec![vec![json!("committed")]]);
    assert!(rows(f, &format!("SELECT id FROM {table} WHERE id = 3")).is_empty());

    // dbx-core has no manual transaction session for SQL Server (`begin_transaction_session` takes
    // PostgreSQL, MySQL and agent / external-driver pools only), as in Tauri.
    if db == DatabaseType::SqlServer {
        return;
    }
    let result = grid_page(f, select);
    // The tab's manual transaction (`begin_manual_transaction`, as a query tab in manual mode has).
    let session = block(dbx_core::query::begin_manual_transaction(&f.services.state, "c1", &f.database, None, None))
        .expect("begin");
    let mut pending = PendingChanges::new();
    pending.set_cell(RowRef::Source(row_of(&result, 2)), 1, json!("rolled back"), &json!("n2"));
    let prepared = prepare(db, meta, &result, &pending);
    execute(f, &prepared, Some(&session)).expect("in the transaction");
    block(f.executor.rollback(&session)).expect("rollback");
    assert_eq!(rows(f, &format!("SELECT name FROM {table} WHERE id = 2")), vec![vec![json!("n2")]]);
}

/// Two identical keyless rows: the save carries a guard and the guard counts 2.
fn keyless_guard_counts_two(f: &Fixture, db: DatabaseType, meta: &TableMeta, select: &str) {
    assert!(meta.primary_keys.is_empty(), "{:?}", meta.primary_keys);
    let result = grid_page(f, select);
    let mut pending = PendingChanges::new();
    pending.set_cell(RowRef::Source(0), 0, json!("other"), &json!("same"));
    let prepared = prepare(db, meta, &result, &pending);
    assert_eq!(prepared.keyless_guards.len(), 1);
    let guard = &prepared.keyless_guards[0];
    let count =
        block(f.executor.grid_save_guard_count(&target(f), true, &guard.sql, prepared.execution_schema.clone(), None))
            .expect("count");
    let count = count.and_then(|value| value.as_i64().or_else(|| value.as_str()?.parse().ok()));
    assert_eq!(count, Some(2), "{}", guard.sql);
    assert!(count.unwrap() > i64::from(guard.max_matched_rows));
}

#[test]
#[ignore]
fn pg_edit_commit_and_rollback() {
    let Some(url) = local_url("DBX_GPUI_TEST_PG_URL") else { return };
    let f = fixture(&url, "postgres");
    exec(&f, "DROP TABLE IF EXISTS public.dbx_p26_commit");
    let _guard = DropGuard(&f, f.database.clone(), "DROP TABLE IF EXISTS public.dbx_p26_commit".into());
    exec(&f, "CREATE TABLE public.dbx_p26_commit (id integer primary key, name text)");
    exec(&f, "INSERT INTO public.dbx_p26_commit VALUES (1, 'n1'), (2, 'n2'), (3, 'n3')");
    let meta = meta(&f, DatabaseType::Postgres, "public", "dbx_p26_commit");
    let select = "SELECT * FROM public.dbx_p26_commit ORDER BY id";
    commit_and_rollback(&f, DatabaseType::Postgres, &meta, select, "public.dbx_p26_commit");
}

/// A bigint beyond 2^53 is written and matched exactly (no float round trip).
#[test]
#[ignore]
fn pg_bigint_edit_is_exact() {
    let Some(url) = local_url("DBX_GPUI_TEST_PG_URL") else { return };
    let f = fixture(&url, "postgres");
    exec(&f, "DROP TABLE IF EXISTS public.dbx_p26_bigint");
    let _guard = DropGuard(&f, f.database.clone(), "DROP TABLE IF EXISTS public.dbx_p26_bigint".into());
    exec(&f, "CREATE TABLE public.dbx_p26_bigint (id bigint primary key, v bigint)");
    exec(&f, "INSERT INTO public.dbx_p26_bigint VALUES (9007199254740993, 1), (9007199254740992, 1)");
    let meta = meta(&f, DatabaseType::Postgres, "public", "dbx_p26_bigint");
    let result = grid_page(&f, "SELECT * FROM public.dbx_p26_bigint ORDER BY id DESC");
    let original = result.rows.cell(0, 1).map(|cell| cell.to_value()).unwrap_or_default();
    let mut pending = PendingChanges::new();
    pending.set_cell(RowRef::Source(0), 1, json!("9223372036854775807"), &original);
    let prepared = prepare(DatabaseType::Postgres, &meta, &result, &pending);
    assert!(prepared.statements[0].contains("9007199254740993"), "{:?}", prepared.statements);
    execute(&f, &prepared, None).expect("save");
    let after = rows(&f, "SELECT v::text FROM public.dbx_p26_bigint ORDER BY id DESC");
    assert_eq!(after, vec![vec![json!("9223372036854775807")], vec![json!("1")]]);
}

#[test]
#[ignore]
fn pg_composite_key() {
    let Some(url) = local_url("DBX_GPUI_TEST_PG_URL") else { return };
    let f = fixture(&url, "postgres");
    exec(&f, "DROP TABLE IF EXISTS public.dbx_p26_pairs");
    let _guard = DropGuard(&f, f.database.clone(), "DROP TABLE IF EXISTS public.dbx_p26_pairs".into());
    exec(&f, "CREATE TABLE public.dbx_p26_pairs (a integer, b integer, v text, PRIMARY KEY (a, b))");
    exec(&f, "INSERT INTO public.dbx_p26_pairs VALUES (1, 1, 'x'), (1, 2, 'y'), (2, 1, 'z')");
    let meta = meta(&f, DatabaseType::Postgres, "public", "dbx_p26_pairs");
    let result = grid_page(&f, "SELECT * FROM public.dbx_p26_pairs ORDER BY a, b");
    let mut pending = PendingChanges::new();
    pending.set_cell(RowRef::Source(1), 2, json!("new"), &json!("y"));
    let prepared = prepare(DatabaseType::Postgres, &meta, &result, &pending);
    execute(&f, &prepared, None).expect("save");
    let after = rows(&f, "SELECT v FROM public.dbx_p26_pairs ORDER BY a, b");
    assert_eq!(after, vec![vec![json!("x")], vec![json!("new")], vec![json!("z")]]);
}

#[test]
#[ignore]
fn pg_keyless_guard() {
    let Some(url) = local_url("DBX_GPUI_TEST_PG_URL") else { return };
    let f = fixture(&url, "postgres");
    exec(&f, "DROP TABLE IF EXISTS public.dbx_p26_dups");
    let _guard = DropGuard(&f, f.database.clone(), "DROP TABLE IF EXISTS public.dbx_p26_dups".into());
    exec(&f, "CREATE TABLE public.dbx_p26_dups (x text)");
    exec(&f, "INSERT INTO public.dbx_p26_dups VALUES ('same'), ('same')");
    let meta = meta(&f, DatabaseType::Postgres, "public", "dbx_p26_dups");
    keyless_guard_counts_two(&f, DatabaseType::Postgres, &meta, "SELECT * FROM public.dbx_p26_dups");
}

/// A MySQL database of its own for the test, dropped at the end.
fn mysql_database<'a>(f: &'a mut Fixture, name: &str) -> DropGuard<'a> {
    exec(f, &format!("CREATE DATABASE IF NOT EXISTS {name}"));
    let home = std::mem::replace(&mut f.database, name.into());
    DropGuard(f, home, format!("DROP DATABASE IF EXISTS {name}"))
}

#[test]
#[ignore]
fn mysql_edit_commit_and_rollback() {
    let Some(url) = local_url("DBX_GPUI_TEST_MYSQL_URL") else { return };
    let mut f = fixture(&url, "mysql");
    let guard = mysql_database(&mut f, "dbx_p26_commit");
    let f = guard.0;
    exec(f, "CREATE TABLE dbx_p26_commit (id int primary key, name varchar(20))");
    exec(f, "INSERT INTO dbx_p26_commit VALUES (1, 'n1'), (2, 'n2'), (3, 'n3')");
    let meta = meta(f, DatabaseType::Mysql, "dbx_p26_commit", "dbx_p26_commit");
    commit_and_rollback(f, DatabaseType::Mysql, &meta, "SELECT * FROM dbx_p26_commit ORDER BY id", "dbx_p26_commit");
}

#[test]
#[ignore]
fn mysql_keyless_guard() {
    let Some(url) = local_url("DBX_GPUI_TEST_MYSQL_URL") else { return };
    let mut f = fixture(&url, "mysql");
    let guard = mysql_database(&mut f, "dbx_p26_dups");
    let f = guard.0;
    exec(f, "CREATE TABLE dbx_p26_dups (x varchar(20))");
    exec(f, "INSERT INTO dbx_p26_dups VALUES ('same'), ('same')");
    let meta = meta(f, DatabaseType::Mysql, "dbx_p26_dups", "dbx_p26_dups");
    keyless_guard_counts_two(f, DatabaseType::Mysql, &meta, "SELECT * FROM dbx_p26_dups");
}

/// Drops a SQL Server test database even while the pool still holds connections to it (a plain
/// `DROP DATABASE` fails then and leaves the database, and its tables, for the next run).
fn mssql_force_drop(name: &str) -> String {
    format!(
        "IF DB_ID('{name}') IS NOT NULL BEGIN ALTER DATABASE {name} SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE {name} END"
    )
}

/// A SQL Server database of its own for the test, dropped at the end.
fn mssql_database<'a>(f: &'a mut Fixture, name: &str) -> DropGuard<'a> {
    exec(f, &mssql_force_drop(name));
    exec(f, &format!("CREATE DATABASE {name}"));
    let home = std::mem::replace(&mut f.database, name.into());
    DropGuard(f, home, mssql_force_drop(name))
}

#[test]
#[ignore]
fn mssql_edit_commit_and_rollback() {
    let Some(url) = local_url("DBX_GPUI_TEST_MSSQL_URL") else { return };
    let mut f = fixture(&url, "master");
    let guard = mssql_database(&mut f, "dbx_p26_commit");
    let f = guard.0;
    exec(f, "CREATE TABLE dbo.dbx_p26_commit (id int primary key, name nvarchar(20))");
    exec(f, "INSERT INTO dbo.dbx_p26_commit VALUES (1, 'n1'), (2, 'n2'), (3, 'n3')");
    let meta = meta(f, DatabaseType::SqlServer, "dbo", "dbx_p26_commit");
    let select = "SELECT * FROM dbo.dbx_p26_commit ORDER BY id";
    commit_and_rollback(f, DatabaseType::SqlServer, &meta, select, "dbo.dbx_p26_commit");
}

#[test]
#[ignore]
fn mssql_composite_key() {
    let Some(url) = local_url("DBX_GPUI_TEST_MSSQL_URL") else { return };
    let mut f = fixture(&url, "master");
    let guard = mssql_database(&mut f, "dbx_p26_pairs");
    let f = guard.0;
    exec(f, "CREATE TABLE dbo.dbx_p26_pairs (a int, b int, v nvarchar(20), PRIMARY KEY (a, b))");
    exec(f, "INSERT INTO dbo.dbx_p26_pairs VALUES (1, 1, 'x'), (1, 2, 'y'), (2, 1, 'z')");
    let meta = meta(f, DatabaseType::SqlServer, "dbo", "dbx_p26_pairs");
    let result = grid_page(f, "SELECT * FROM dbo.dbx_p26_pairs ORDER BY a, b");
    let mut pending = PendingChanges::new();
    pending.set_cell(RowRef::Source(1), 2, json!("new"), &json!("y"));
    let prepared = prepare(DatabaseType::SqlServer, &meta, &result, &pending);
    execute(f, &prepared, None).expect("save");
    let after = rows(f, "SELECT v FROM dbo.dbx_p26_pairs ORDER BY a, b");
    assert_eq!(after, vec![vec![json!("x")], vec![json!("new")], vec![json!("z")]]);
}
