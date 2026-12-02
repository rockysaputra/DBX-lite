//! The P3.2 object actions against real servers (ruling R10): PostgreSQL, MySQL and SQL Server.
//! All `#[ignore]`: they read `DBX_GPUI_TEST_PG_URL`, `DBX_GPUI_TEST_MYSQL_URL` and
//! `DBX_GPUI_TEST_MSSQL_URL` (throwaway containers on 127.0.0.1) and skip when one is unset.
//!
//! Each test creates `dbx_p32_*` objects through the same builders and backend calls the sidebar
//! actions use (`Executor::query_rows`, `execute_script`, `execute_multi_statements`) and drops them again,
//! also when an assertion fails. They run at Build 3.
//!
//! The end-review fix round added the cases of the plan's "Live checks". Every test that uses
//! `dbx_p32_actions` (a schema on PostgreSQL, a database on MySQL and SQL Server, a database for the
//! database-comment case) creates it and drops it in `Drop`; those tests hold `SERIAL`, so two of them never
//! share the name. The rename-database case drives the orchestrator's order through the executor seam, see
//! its doc comment.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};

use dbx_core::db::ObjectSourceKind;
use dbx_core::db_admin_sql::{
    build_create_database_sql, build_create_schema_sql, build_drop_database_sql, build_drop_schema_sql,
    build_rename_database_preflight_sql, build_rename_database_sql, build_update_database_properties_sql,
    CreateDatabaseSqlOptions, DatabaseCreationTarget, DatabaseNameSqlOptions, DatabaseObjectType,
    DatabasePropertyEditSqlOptions, DatabasePropertyTarget, SchemaNameSqlOptions, TableChildObjectType,
};
use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use dbx_core::object_source_sql::{build_routine_rename_object_source_statements, RoutineRenameObjectSourceInput};
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connections::connect_flow::{PasswordAnswer, PasswordPrompter};
use dbx_gpui::connections::form::{ConnectionForm, GlobalTimeouts};
use dbx_gpui::connections::submit::connection_config_for_submit;
use dbx_gpui::objects::batch::{run_batch_table_drop, BatchProgress};
use dbx_gpui::objects::charset::parse_create_database_charset_metadata;
use dbx_gpui::objects::clipboard::{
    run_table_paste, ClipboardContext, PasteEntry, PasteOps, PasteTableMode, TableClipboardEntry,
};
use dbx_gpui::objects::db_admin::{
    build_get_database_comment_sql, build_get_schema_comment_sql, database_charset_properties_sql,
    database_rename_maintenance_database, parse_rename_preflight, result_column_value, step_status, StepStatus,
};
use dbx_gpui::objects::duplicate::{
    build_duplicate_table_structure_plan, CoreMetadataSource, DuplicatePlan, DuplicatePlanOptions, TableMetadataSource,
};
use dbx_gpui::objects::ops::{build_sql, ObjectOp, OpTarget, TableRef};
use dbx_gpui::query::executor::{statement_outcomes, Executor, MultiOptions, QueryTarget};
use dbx_gpui::query::guarded::Guarded;
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services::{self, Services};
use futures::future::{BoxFuture, LocalBoxFuture};
use futures::FutureExt as _;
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
    block(executor.ensure_connected("c1")).expect("connect");
    Fixture { _dir: dir, services, executor, config }
}

fn target(database: &str, schema: Option<&str>) -> QueryTarget {
    QueryTarget {
        connection_id: "c1".into(),
        database: database.into(),
        schema: schema.map(str::to_string),
        catalog: None,
    }
}

fn script(f: &Fixture, database: &str, sql: &str) {
    block(f.executor.execute_script(&target(database, None), sql.to_string()))
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
}

struct Cleanup<'a>(Box<dyn FnMut() + 'a>);

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        (self.0)();
    }
}

/// The rename path of `confirmRenameObject` (`RH:3134-3176`): the preflight on the maintenance database
/// reads ownership and the other sessions; the script (with the terminate step) renames on it.
#[test]
#[ignore]
fn pg_rename_database_runs_on_the_maintenance_database() {
    let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
    let f = fixture(&url);
    let maintenance = database_rename_maintenance_database(f.config.database.as_deref(), "dbx_p32_rename");
    let _ = block(
        f.executor.execute_script(&target(&maintenance, None), "DROP DATABASE IF EXISTS dbx_p32_rename_v2".into()),
    );
    script(&f, &maintenance, "DROP DATABASE IF EXISTS dbx_p32_rename");
    script(&f, &maintenance, "CREATE DATABASE dbx_p32_rename");
    let _cleanup = Cleanup(Box::new(|| {
        for name in ["dbx_p32_rename", "dbx_p32_rename_v2"] {
            let _ = block(
                f.executor.execute_script(&target(&maintenance, None), format!("DROP DATABASE IF EXISTS {name}")),
            );
        }
    }));

    let preflight = build_rename_database_preflight_sql(Some(DatabaseType::Postgres), "dbx_p32_rename").unwrap();
    let result = block(f.executor.query_rows(&target(&maintenance, None), preflight, None)).expect("preflight");
    let parsed = parse_rename_preflight(&result);
    assert!(parsed.is_owner, "the test user created it: {parsed:?}");
    assert_eq!(parsed.prepared_transactions, 0);

    let sql =
        build_rename_database_sql(Some(DatabaseType::Postgres), "dbx_p32_rename", "dbx_p32_rename_v2", true).unwrap();
    script(&f, &maintenance, &sql);
    let renamed = block(f.executor.query_rows(
        &target(&maintenance, None),
        "SELECT datname FROM pg_database WHERE datname = 'dbx_p32_rename_v2'".into(),
        Some(1),
    ))
    .expect("read back");
    assert_eq!(result_column_value(&renamed, &["datname"]), "dbx_p32_rename_v2");
}

/// The comment reads of the properties and schema-comment dialogs (`DA:366-378`), after the writes their
/// confirms build.
#[test]
#[ignore]
fn pg_database_and_schema_comments_round_trip() {
    let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
    let f = fixture(&url);
    let database = f.config.database.clone().filter(|d| !d.is_empty()).unwrap_or_else(|| "postgres".into());
    script(&f, &database, "DROP SCHEMA IF EXISTS dbx_p32_comment CASCADE; CREATE SCHEMA dbx_p32_comment");
    let _cleanup = Cleanup(Box::new(|| {
        let _ = block(
            f.executor.execute_script(&target(&database, None), "DROP SCHEMA IF EXISTS dbx_p32_comment CASCADE".into()),
        );
    }));

    let schema_sql = build_update_database_properties_sql(DatabasePropertyEditSqlOptions {
        database_type: Some(DatabaseType::Postgres),
        driver_profile: None,
        target: DatabasePropertyTarget::Schema,
        name: "dbx_p32_comment".into(),
        charset: None,
        collation: None,
        comment: Some("orders' area".into()),
    })
    .unwrap();
    script(&f, &database, &schema_sql);
    let read = build_get_schema_comment_sql(Some(DatabaseType::Postgres), "dbx_p32_comment").unwrap();
    let result =
        block(f.executor.query_rows(&target(&database, Some("dbx_p32_comment")), read, Some(1))).expect("read");
    assert_eq!(result_column_value(&result, &["comment"]), "orders' area");

    let read = build_get_database_comment_sql(Some(DatabaseType::Postgres), &database).unwrap();
    let result = block(f.executor.query_rows(&target(&database, None), read, Some(1))).expect("database comment");
    assert_eq!(result.columns.first().map(|c| c.to_lowercase()), Some("comment".into()));
}

/// Create Database on MySQL (`RH:3903-3935`, `RH:4077-4133`): the charset metadata on `""`, the step through
/// `executeMulti` (continue on error) on `""`, the SCHEMATA read of the properties dialog, then the DROP on `""`.
#[test]
#[ignore]
fn mysql_create_database_with_charset_on_empty_database() {
    let Some(url) = server_url("DBX_GPUI_TEST_MYSQL_URL") else { return };
    let f = fixture(&url);
    let _ = block(f.executor.execute_script(&target("", None), "DROP DATABASE IF EXISTS dbx_p32_create".into()));
    let _cleanup = Cleanup(Box::new(|| {
        let _ = block(f.executor.execute_script(&target("", None), "DROP DATABASE IF EXISTS dbx_p32_create".into()));
    }));

    let charsets = block(f.executor.query_rows(&target("", None), "SHOW CHARACTER SET".into(), Some(1_000))).unwrap();
    let collations = block(f.executor.query_rows(&target("", None), "SHOW COLLATION".into(), Some(10_000))).unwrap();
    let meta = parse_create_database_charset_metadata(&charsets, &collations);
    assert!(meta.charsets.iter().any(|charset| charset == "utf8mb4"), "{:?}", meta.charsets);

    let sql = build_create_database_sql(CreateDatabaseSqlOptions {
        database_type: Some(DatabaseType::Mysql),
        driver_profile: None,
        target: Some(DatabaseCreationTarget::Database),
        parent: None,
        name: "dbx_p32_create".into(),
        charset: Some("latin1".into()),
        collation: Some("latin1_bin".into()),
    })
    .unwrap();
    let options = MultiOptions { max_rows: Some(1_000), continue_on_error: true, timeout_secs: None };
    let results = block(f.executor.execute_multi_statements(&target("", None), sql, options, |_| {})).expect("plan");
    assert_eq!(step_status(&statement_outcomes(&results)), StepStatus::Success);

    let read = database_charset_properties_sql("dbx_p32_create");
    let result = block(f.executor.query_rows(&target("dbx_p32_create", None), read, Some(1))).expect("SCHEMATA");
    assert_eq!(result_column_value(&result, &["charset", "DEFAULT_CHARACTER_SET_NAME"]), "latin1");
    assert_eq!(result_column_value(&result, &["collation", "DEFAULT_COLLATION_NAME"]), "latin1_bin");

    let drop = build_drop_database_sql(DatabaseNameSqlOptions {
        database_type: Some(DatabaseType::Mysql),
        name: "dbx_p32_create".into(),
    });
    script(&f, "", &drop);
}

/// SQL Server create and drop database on `""` (Review Focus 5).
#[test]
#[ignore]
fn mssql_create_and_drop_database_on_empty_database() {
    let Some(url) = server_url("DBX_GPUI_TEST_MSSQL_URL") else { return };
    let f = fixture(&url);
    let _ = block(f.executor.execute_script(&target("", None), "DROP DATABASE IF EXISTS dbx_p32_mssql".into()));
    let _cleanup = Cleanup(Box::new(|| {
        let _ = block(f.executor.execute_script(&target("", None), "DROP DATABASE IF EXISTS dbx_p32_mssql".into()));
    }));
    let create = build_create_database_sql(CreateDatabaseSqlOptions {
        database_type: Some(DatabaseType::SqlServer),
        driver_profile: None,
        target: Some(DatabaseCreationTarget::Database),
        parent: None,
        name: "dbx_p32_mssql".into(),
        charset: None,
        collation: None,
    })
    .unwrap();
    let options = MultiOptions { max_rows: Some(1_000), continue_on_error: true, timeout_secs: None };
    let results =
        block(f.executor.execute_multi_statements(&target("", None), create, options, |_| {})).expect("create");
    assert_eq!(step_status(&statement_outcomes(&results)), StepStatus::Success);
    let drop = build_drop_database_sql(DatabaseNameSqlOptions {
        database_type: Some(DatabaseType::SqlServer),
        name: "dbx_p32_mssql".into(),
    });
    script(&f, "", &drop);
    let left = block(f.executor.query_rows(
        &target("", None),
        "SELECT COUNT(*) AS n FROM sys.databases WHERE name = 'dbx_p32_mssql'".into(),
        Some(1),
    ))
    .expect("count");
    assert_eq!(result_column_value(&left, &["n"]), "0");
}

// =====================================================================================================
// The "Live checks" of the plan (R10), added by the end-review fix round.
// =====================================================================================================

const ACTIONS: &str = "dbx_p32_actions";

static SERIAL: Mutex<()> = Mutex::new(());

/// Held for the whole test: the tests below share the one `dbx_p32_actions` name on a server.
fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Runs `future` on the dbx-core runtime (a worker thread, big stack) and waits for it.
fn on_runtime<T: Send + 'static>(future: impl std::future::Future<Output = T> + Send + 'static) -> T {
    let runtime = services::runtime().expect("runtime");
    runtime.block_on(runtime.spawn(future)).expect("runtime task")
}

fn op_target(db_type: DatabaseType) -> OpTarget {
    OpTarget { db_type, driver_profile: None, identifier_quote: None }
}

fn table(schema: Option<&str>, name: &str) -> TableRef {
    TableRef { schema: schema.map(str::to_string), name: name.into() }
}

/// One op through the sidebar's two steps: `objects::ops::build_sql`, then the guarded statement's run
/// (`Executor::execute_statement`, tree timeout).
fn run_op(f: &Fixture, database: &str, db_type: DatabaseType, op: &ObjectOp) -> Result<i64, String> {
    let sql = build_sql(&op_target(db_type), op)?;
    block(f.executor.execute_statement(&target(database, None), sql, None, Some(60)))
}

/// The `n` column of the first row of `sql`.
fn read_n(f: &Fixture, database: &str, sql: &str) -> String {
    let result = block(f.executor.query_rows(&target(database, None), sql.to_string(), Some(1)))
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
    result_column_value(&result, &["n"])
}

/// `dbx_core::schema::list_tables_core`: the table and view names of `schema`, sorted.
fn list_tables(f: &Fixture, database: &str, schema: &str) -> Vec<String> {
    let state = f.services.state.clone();
    let (database, schema) = (database.to_string(), schema.to_string());
    let tables = on_runtime(async move {
        dbx_core::schema::list_tables_core(&state, "c1", &database, &schema, None, None, None, None, None).await
    })
    .expect("list tables");
    let mut names: Vec<String> = tables.into_iter().map(|table| table.name).collect();
    names.sort();
    names
}

fn names(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

/// `api.closeDatabaseConnection(connectionId, database)`: the pool of one database.
fn close_pool(f: &Fixture, database: &str) {
    let state = f.services.state.clone();
    let database = database.to_string();
    let _ = on_runtime(async move { dbx_app::connect::close_database_connection(&state, "c1", &database).await });
}

fn pg_database(f: &Fixture) -> String {
    f.config.database.clone().filter(|database| !database.is_empty()).unwrap_or_else(|| "postgres".into())
}

/// `dbx_p32_actions` as a PostgreSQL schema in the configured database, dropped again in `Drop`.
fn pg_scope<'a>(f: &'a Fixture, database: &'a str) -> Cleanup<'a> {
    script(f, database, "DROP SCHEMA IF EXISTS dbx_p32_actions CASCADE; CREATE SCHEMA dbx_p32_actions");
    Cleanup(Box::new(move || {
        let _ = block(
            f.executor.execute_script(&target(database, None), "DROP SCHEMA IF EXISTS dbx_p32_actions CASCADE".into()),
        );
    }))
}

/// `dbx_p32_actions` as a MySQL database, dropped again in `Drop`.
fn mysql_scope(f: &Fixture) -> Cleanup<'_> {
    script(f, "", "DROP DATABASE IF EXISTS dbx_p32_actions");
    script(f, "", "CREATE DATABASE dbx_p32_actions");
    Cleanup(Box::new(move || {
        let _ = block(f.executor.execute_script(&target("", None), "DROP DATABASE IF EXISTS dbx_p32_actions".into()));
    }))
}

/// Drops the SQL Server database `name`: its pool first, then single-user so open sessions cannot block it.
fn mssql_drop_database(f: &Fixture, name: &str) {
    close_pool(f, name);
    let _ = block(f.executor.execute_script(
        &target("", None),
        format!("IF DB_ID('{name}') IS NOT NULL ALTER DATABASE [{name}] SET SINGLE_USER WITH ROLLBACK IMMEDIATE"),
    ));
    let _ = block(f.executor.execute_script(&target("", None), format!("DROP DATABASE IF EXISTS [{name}]")));
}

/// `dbx_p32_actions` as a SQL Server database, dropped again in `Drop`.
fn mssql_scope(f: &Fixture) -> Cleanup<'_> {
    mssql_drop_database(f, ACTIONS);
    script(f, "", &format!("CREATE DATABASE [{ACTIONS}]"));
    Cleanup(Box::new(move || mssql_drop_database(f, ACTIONS)))
}

/// What the workspace answers `PasteOps` with, over the real executor and dbx-core.
struct LiveOps {
    services: Services,
    executor: Executor,
    db_type: DatabaseType,
}

impl LiveOps {
    fn metadata(&self, entry: &PasteEntry) -> CoreMetadataSource {
        CoreMetadataSource::new(
            self.services.clone(),
            self.executor.clone(),
            entry.source.context.connection_id.clone(),
            entry.source.context.database.clone(),
            None,
        )
    }
}

impl PasteOps for LiveOps {
    fn structure_plan(&self, entry: &PasteEntry) -> LocalBoxFuture<'static, Result<DuplicatePlan, String>> {
        let metadata = self.metadata(entry);
        let options = DuplicatePlanOptions {
            database_type: Some(self.db_type),
            schema: entry.source.context.schema.clone(),
            source_name: entry.source.table_name.clone(),
            target_name: entry.target_name.clone(),
            table_comment: entry.source.table_comment.clone(),
            identifier_quote: None,
            source_columns: None,
        };
        async move { build_duplicate_table_structure_plan(options, &metadata).await }.boxed_local()
    }

    fn columns(&self, entry: &PasteEntry) -> LocalBoxFuture<'static, Result<Vec<dbx_core::db::ColumnInfo>, String>> {
        let schema = entry.source.context.schema.clone().unwrap_or_default();
        self.metadata(entry).columns(&schema, &entry.source.table_name)
    }

    fn run(&self, entry: &PasteEntry, sql: String, script: bool) -> LocalBoxFuture<'static, Guarded<i64>> {
        let executor = self.executor.clone();
        let target = target(&entry.source.context.database, None);
        async move {
            let ran = if script {
                executor.execute_script(&target, sql.clone()).await
            } else {
                executor.execute_statement(&target, sql.clone(), None, Some(60)).await
            };
            match ran {
                Ok(rows) => Guarded::Done(rows),
                Err(error) => panic!("{sql}: {error}"),
            }
        }
        .boxed_local()
    }
}

// ------------------------------------------------------------------------------------- PostgreSQL

/// Vacuum (`TM:214-232`): FULL rewrites the table (a new `relfilenode`), ANALYZE fills `reltuples`.
#[test]
#[ignore]
fn pg_vacuum_full_analyze() {
    let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
    let _serial = serial();
    let f = fixture(&url);
    let database = pg_database(&f);
    let _cleanup = pg_scope(&f, &database);
    script(
        &f,
        &database,
        "CREATE TABLE dbx_p32_actions.t(id int); INSERT INTO dbx_p32_actions.t SELECT g FROM generate_series(1, 100) g",
    );
    let relfilenode = || {
        read_n(&f, &database, "SELECT relfilenode::text AS n FROM pg_class WHERE oid = 'dbx_p32_actions.t'::regclass")
    };
    let before = relfilenode();

    let full = ObjectOp::Vacuum { table: table(Some(ACTIONS), "t"), full: true, analyze: false };
    run_op(&f, &database, DatabaseType::Postgres, &full).expect("VACUUM FULL");
    assert_ne!(relfilenode(), before, "VACUUM FULL rewrote the table");

    let analyze = ObjectOp::Vacuum { table: table(Some(ACTIONS), "t"), full: false, analyze: true };
    run_op(&f, &database, DatabaseType::Postgres, &analyze).expect("VACUUM ANALYZE");
    let tuples = read_n(
        &f,
        &database,
        "SELECT reltuples::bigint::text AS n FROM pg_class WHERE oid = 'dbx_p32_actions.t'::regclass",
    );
    assert_eq!(tuples, "100");
}

/// Truncate with CASCADE (`TM:512`): without it a referenced table cannot be truncated; with it the
/// referencing table is emptied too.
#[test]
#[ignore]
fn pg_truncate_cascade() {
    let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
    let _serial = serial();
    let f = fixture(&url);
    let database = pg_database(&f);
    let _cleanup = pg_scope(&f, &database);
    script(
        &f,
        &database,
        "CREATE TABLE dbx_p32_actions.parent(id int PRIMARY KEY); \
         CREATE TABLE dbx_p32_actions.child(pid int REFERENCES dbx_p32_actions.parent(id)); \
         INSERT INTO dbx_p32_actions.parent VALUES (1), (2); INSERT INTO dbx_p32_actions.child VALUES (1), (2)",
    );

    let plain = ObjectOp::Truncate { table: table(Some(ACTIONS), "parent"), cascade: false };
    assert!(run_op(&f, &database, DatabaseType::Postgres, &plain).is_err(), "a referenced table is refused");
    assert_eq!(read_n(&f, &database, "SELECT COUNT(*) AS n FROM dbx_p32_actions.parent"), "2");

    let cascade = ObjectOp::Truncate { table: table(Some(ACTIONS), "parent"), cascade: true };
    run_op(&f, &database, DatabaseType::Postgres, &cascade).expect("TRUNCATE CASCADE");
    assert_eq!(read_n(&f, &database, "SELECT COUNT(*) AS n FROM dbx_p32_actions.parent"), "0");
    assert_eq!(read_n(&f, &database, "SELECT COUNT(*) AS n FROM dbx_p32_actions.child"), "0");
}

/// Rename of a table and of a view (`buildRenameObjectSql`), checked through the schema listing.
#[test]
#[ignore]
fn pg_rename_table_and_view() {
    let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
    let _serial = serial();
    let f = fixture(&url);
    let database = pg_database(&f);
    let _cleanup = pg_scope(&f, &database);
    script(
        &f,
        &database,
        "CREATE TABLE dbx_p32_actions.old_t(id int); CREATE VIEW dbx_p32_actions.old_v AS SELECT id FROM dbx_p32_actions.old_t",
    );
    assert_eq!(list_tables(&f, &database, ACTIONS), names(&["old_t", "old_v"]));

    for (object_type, old_name, new_name) in
        [(DatabaseObjectType::View, "old_v", "new_v"), (DatabaseObjectType::Table, "old_t", "new_t")]
    {
        let rename = ObjectOp::Rename {
            object_type,
            schema: Some(ACTIONS.into()),
            old_name: old_name.into(),
            new_name: new_name.into(),
        };
        run_op(&f, &database, DatabaseType::Postgres, &rename).unwrap_or_else(|error| panic!("{old_name}: {error}"));
    }
    assert_eq!(list_tables(&f, &database, ACTIONS), names(&["new_t", "new_v"]));
}

/// The source-backed function rename (`RH:3103`, `RH:3202`): the real `Executor::object_source` text must be
/// something `build_routine_rename_object_source_statements` can rewrite; the statements then run in order.
#[test]
#[ignore]
fn pg_source_backed_function_rename() {
    let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
    let _serial = serial();
    let f = fixture(&url);
    let database = pg_database(&f);
    let _cleanup = pg_scope(&f, &database);
    script(
        &f,
        &database,
        "CREATE FUNCTION dbx_p32_actions.f_old(x integer) RETURNS integer LANGUAGE sql AS 'SELECT x + 1'",
    );

    let source = block(f.executor.object_source(
        &f.config,
        &database,
        ACTIONS,
        "f_old",
        ObjectSourceKind::Function,
        Some("x integer"),
        None,
    ))
    .expect("the function's source");
    let statements = build_routine_rename_object_source_statements(RoutineRenameObjectSourceInput {
        database_type: DatabaseType::Postgres,
        object_type: ObjectSourceKind::Function,
        schema: Some(ACTIONS.into()),
        name: "f_old".into(),
        new_name: "f_new".into(),
        source: source.source,
    })
    .expect("the rename statements");
    assert!(statements.len() >= 2, "create the new routine, then drop the old one: {statements:?}");
    for sql in statements {
        block(f.executor.execute_statement(&target(&database, Some(ACTIONS)), sql.clone(), None, Some(60)))
            .unwrap_or_else(|error| panic!("{sql}: {error}"));
    }

    let left = read_n(
        &f,
        &database,
        "SELECT string_agg(p.proname, ',' ORDER BY p.proname) AS n FROM pg_proc p \
         JOIN pg_namespace s ON s.oid = p.pronamespace WHERE s.nspname = 'dbx_p32_actions'",
    );
    assert_eq!(left, "f_new");
    assert_eq!(read_n(&f, &database, "SELECT dbx_p32_actions.f_new(1) AS n"), "2", "the body survived");
}

/// Create Schema, the schema comment and Drop Schema (`RH:4210-4282`, `RH:3720-3786`).
#[test]
#[ignore]
fn pg_create_drop_schema() {
    let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
    let _serial = serial();
    let f = fixture(&url);
    let database = pg_database(&f);
    script(&f, &database, "DROP SCHEMA IF EXISTS dbx_p32_actions CASCADE");
    let _cleanup = Cleanup(Box::new(|| {
        let _ = block(
            f.executor.execute_script(&target(&database, None), "DROP SCHEMA IF EXISTS dbx_p32_actions CASCADE".into()),
        );
    }));
    let schema_exists =
        || read_n(&f, &database, "SELECT COUNT(*) AS n FROM pg_namespace WHERE nspname = 'dbx_p32_actions'");

    let create = build_create_schema_sql(SchemaNameSqlOptions {
        database_type: Some(DatabaseType::Postgres),
        name: ACTIONS.into(),
    })
    .unwrap();
    script(&f, &database, &create);
    assert_eq!(schema_exists(), "1");

    let comment_sql = build_update_database_properties_sql(DatabasePropertyEditSqlOptions {
        database_type: Some(DatabaseType::Postgres),
        driver_profile: None,
        target: DatabasePropertyTarget::Schema,
        name: ACTIONS.into(),
        charset: None,
        collation: None,
        comment: Some("p32 schema".into()),
    })
    .unwrap();
    script(&f, &database, &comment_sql);
    let read = build_get_schema_comment_sql(Some(DatabaseType::Postgres), ACTIONS).unwrap();
    let comment = block(f.executor.query_rows(&target(&database, Some(ACTIONS)), read, Some(1))).expect("comment");
    assert_eq!(result_column_value(&comment, &["comment"]), "p32 schema");

    let drop = build_drop_schema_sql(SchemaNameSqlOptions {
        database_type: Some(DatabaseType::Postgres),
        name: ACTIONS.into(),
    });
    script(&f, &database, &drop);
    assert_eq!(schema_exists(), "0");
}

/// The database comment write and read (`RH:3590-3718`) on a throwaway database `dbx_p32_actions`.
#[test]
#[ignore]
fn pg_database_comment_write_and_read() {
    let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
    let _serial = serial();
    let f = fixture(&url);
    let maintenance = database_rename_maintenance_database(f.config.database.as_deref(), ACTIONS);
    let drop_database = || {
        close_pool(&f, ACTIONS);
        let _ = block(
            f.executor.execute_script(&target(&maintenance, None), "DROP DATABASE IF EXISTS dbx_p32_actions".into()),
        );
    };
    drop_database();
    let _cleanup = Cleanup(Box::new(drop_database));
    script(&f, &maintenance, "CREATE DATABASE dbx_p32_actions");

    let write = build_update_database_properties_sql(DatabasePropertyEditSqlOptions {
        database_type: Some(DatabaseType::Postgres),
        driver_profile: None,
        target: DatabasePropertyTarget::Database,
        name: ACTIONS.into(),
        charset: None,
        collation: None,
        comment: Some("p32 database".into()),
    })
    .unwrap();
    script(&f, ACTIONS, &write);
    let read = build_get_database_comment_sql(Some(DatabaseType::Postgres), ACTIONS).unwrap();
    let result = block(f.executor.query_rows(&target(ACTIONS, None), read, Some(1))).expect("database comment");
    assert_eq!(result_column_value(&result, &["comment"]), "p32 database");
}

/// Rename database with the preflight (`RH:3134-3182`). `rename_database()` needs a GPUI window and the
/// private `DbAdminBackend`, so this drives the same order through the executor seam: open a pool on the
/// target, read the preflight (the open pool counts as an active session), close the pool the way the
/// backend's `close_database` does (`dbx_app::connect::close_database_connection`), wait for the session to
/// go, then run the rename script on the maintenance database WITHOUT the terminate step. If the pool had
/// stayed open the rename would fail with "being accessed by other users".
#[test]
#[ignore]
fn pg_rename_database_closes_open_pool_first() {
    let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
    let _serial = serial();
    let f = fixture(&url);
    let maintenance = database_rename_maintenance_database(f.config.database.as_deref(), ACTIONS);
    let renamed = "dbx_p32_actions_v2";
    let drop_all = || {
        for name in [ACTIONS, renamed] {
            close_pool(&f, name);
            let _ = block(
                f.executor.execute_script(&target(&maintenance, None), format!("DROP DATABASE IF EXISTS {name}")),
            );
        }
    };
    drop_all();
    let _cleanup = Cleanup(Box::new(drop_all));
    script(&f, &maintenance, "CREATE DATABASE dbx_p32_actions");

    // An open pool on the target database.
    assert_eq!(read_n(&f, ACTIONS, "SELECT 1 AS n"), "1");
    let preflight_sql = build_rename_database_preflight_sql(Some(DatabaseType::Postgres), ACTIONS).unwrap();
    let preflight = || {
        let result =
            block(f.executor.query_rows(&target(&maintenance, None), preflight_sql.clone(), None)).expect("preflight");
        parse_rename_preflight(&result)
    };
    let before = preflight();
    assert!(before.is_owner, "{before:?}");
    assert_eq!(before.prepared_transactions, 0);
    assert!(before.active_connections >= 1, "the open pool is a session: {before:?}");

    // `beforeExecute: closeDatabaseConnection(connectionId, node.label)`.
    close_pool(&f, ACTIONS);
    let mut left = before.active_connections;
    for _ in 0..50 {
        left = preflight().active_connections;
        if left == 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(left, 0, "closing the pool ended its sessions");

    let sql = build_rename_database_sql(Some(DatabaseType::Postgres), ACTIONS, renamed, false).unwrap();
    script(&f, &maintenance, &sql);
    let found =
        read_n(&f, &maintenance, "SELECT COUNT(*) AS n FROM pg_database WHERE datname IN ('dbx_p32_actions_v2')");
    assert_eq!(found, "1");
    assert_eq!(
        read_n(&f, &maintenance, "SELECT COUNT(*) AS n FROM pg_database WHERE datname = 'dbx_p32_actions'"),
        "0"
    );
}

// ----------------------------------------------------------------------------------------- MySQL

/// AUTO_INCREMENT at the top of the `u64` range (`"18446744073709551615"`, `dbAdminSql.spec.ts:56-69`): the
/// value is sent as the decimal string. The next insert takes exactly that id. MySQL 8.4 reserves `u64::MAX` itself
/// (an insert at it fails with error 1467), so the insert runs after the value is set one below the top.
#[test]
#[ignore]
fn mysql_auto_increment_u64_max() {
    let Some(url) = server_url("DBX_GPUI_TEST_MYSQL_URL") else { return };
    let _serial = serial();
    let f = fixture(&url);
    let _cleanup = mysql_scope(&f);
    script(&f, ACTIONS, "CREATE TABLE t(id BIGINT UNSIGNED AUTO_INCREMENT PRIMARY KEY, v INT)");

    let op = ObjectOp::AutoIncrement { table: table(None, "t"), value: "18446744073709551615".into() };
    run_op(&f, ACTIONS, DatabaseType::Mysql, &op).expect("ALTER TABLE ... AUTO_INCREMENT");
    let op = ObjectOp::AutoIncrement { table: table(None, "t"), value: "18446744073709551614".into() };
    run_op(&f, ACTIONS, DatabaseType::Mysql, &op).expect("ALTER TABLE ... AUTO_INCREMENT one below the top");
    script(&f, ACTIONS, "INSERT INTO t(v) VALUES (1)");
    assert_eq!(read_n(&f, ACTIONS, "SELECT CAST(id AS CHAR) AS n FROM t"), "18446744073709551614");
}

/// Edit Properties on MySQL (`RH:3590-3718`): the charset and collation, read back from SCHEMATA.
#[test]
#[ignore]
fn mysql_charset_edit() {
    let Some(url) = server_url("DBX_GPUI_TEST_MYSQL_URL") else { return };
    let _serial = serial();
    let f = fixture(&url);
    let _cleanup = mysql_scope(&f);

    let sql = build_update_database_properties_sql(DatabasePropertyEditSqlOptions {
        database_type: Some(DatabaseType::Mysql),
        driver_profile: None,
        target: DatabasePropertyTarget::Database,
        name: ACTIONS.into(),
        charset: Some("latin1".into()),
        collation: Some("latin1_bin".into()),
        comment: None,
    })
    .unwrap();
    script(&f, ACTIONS, &sql);
    let read = database_charset_properties_sql(ACTIONS);
    let result = block(f.executor.query_rows(&target(ACTIONS, None), read, Some(1))).expect("SCHEMATA");
    assert_eq!(result_column_value(&result, &["charset", "DEFAULT_CHARACTER_SET_NAME"]), "latin1");
    assert_eq!(result_column_value(&result, &["collation", "DEFAULT_COLLATION_NAME"]), "latin1_bin");
}

/// Duplicate structure on MySQL (`CREATE TABLE ... LIKE`): the table comment and the column comments come
/// along.
#[test]
#[ignore]
fn mysql_duplicate_with_comments() {
    let Some(url) = server_url("DBX_GPUI_TEST_MYSQL_URL") else { return };
    let _serial = serial();
    let f = fixture(&url);
    let _cleanup = mysql_scope(&f);
    script(
        &f,
        ACTIONS,
        "CREATE TABLE src(id INT COMMENT 'the id', name VARCHAR(20) COMMENT 'the name') COMMENT = 'src comment'",
    );
    let metadata = CoreMetadataSource::new(f.services.clone(), f.executor.clone(), "c1", ACTIONS, None);
    let plan = block(build_duplicate_table_structure_plan(
        DuplicatePlanOptions {
            database_type: Some(DatabaseType::Mysql),
            schema: None,
            source_name: "src".into(),
            target_name: "src_copy".into(),
            table_comment: Some("src comment".into()),
            identifier_quote: None,
            source_columns: None,
        },
        &metadata,
    ))
    .expect("plan");
    if plan.execute_as_script {
        script(&f, ACTIONS, &plan.sql);
    } else {
        block(f.executor.execute_statement(&target(ACTIONS, None), plan.sql.clone(), None, Some(60)))
            .unwrap_or_else(|error| panic!("{}: {error}", plan.sql));
    }

    assert_eq!(list_tables(&f, ACTIONS, ACTIONS), names(&["src", "src_copy"]));
    let table_comment = read_n(
        &f,
        ACTIONS,
        "SELECT TABLE_COMMENT AS n FROM information_schema.TABLES \
         WHERE TABLE_SCHEMA = 'dbx_p32_actions' AND TABLE_NAME = 'src_copy'",
    );
    assert_eq!(table_comment, "src comment");
    let column_comment = read_n(
        &f,
        ACTIONS,
        "SELECT COLUMN_COMMENT AS n FROM information_schema.COLUMNS \
         WHERE TABLE_SCHEMA = 'dbx_p32_actions' AND TABLE_NAME = 'src_copy' AND COLUMN_NAME = 'name'",
    );
    assert_eq!(column_comment, "the name");
}

/// Paste Structure and Data on MySQL: the virtual generated column is not in the INSERT list
/// (`isWritableTableDataCopyColumn`, `TC:94-109`), and the server computes it in the copy.
#[test]
#[ignore]
fn mysql_paste_skips_generated_column() {
    let Some(url) = server_url("DBX_GPUI_TEST_MYSQL_URL") else { return };
    let _serial = serial();
    let f = fixture(&url);
    let _cleanup = mysql_scope(&f);
    script(
        &f,
        ACTIONS,
        "CREATE TABLE src(id INT PRIMARY KEY, a INT, g INT GENERATED ALWAYS AS (a * 2) VIRTUAL); \
         INSERT INTO src(id, a) VALUES (1, 5), (2, 7)",
    );
    let entry = PasteEntry {
        source: TableClipboardEntry {
            context: ClipboardContext { connection_id: "c1".into(), database: ACTIONS.into(), schema: None },
            table_name: "src".into(),
            table_comment: None,
        },
        target_name: "src_paste".into(),
    };
    let ops = LiveOps { services: f.services.clone(), executor: f.executor.clone(), db_type: DatabaseType::Mysql };
    let report = block(run_table_paste(vec![entry], PasteTableMode::StructureAndData, true, Some("mysql"), None, &ops));
    assert_eq!((report.succeeded, report.failed), (1, 0), "{report:?}");

    assert_eq!(read_n(&f, ACTIONS, "SELECT COUNT(*) AS n FROM src_paste"), "2");
    assert_eq!(read_n(&f, ACTIONS, "SELECT g AS n FROM src_paste WHERE id = 2"), "14", "computed by the server");
}

// ------------------------------------------------------------------------------------- SQL Server

/// The sequential batch drop (`batchTableDrop.ts:35-64`) on SQL Server: one statement at a time through
/// `Executor::execute_statement`, progress after each, and a stop at the first error, so the failure names
/// the table whose drop was refused (`t_parent` is referenced by a foreign key) and `t_later` is untouched.
#[test]
#[ignore]
fn mssql_batch_drop_runs_sequentially_and_attributes_failure() {
    let Some(url) = server_url("DBX_GPUI_TEST_MSSQL_URL") else { return };
    let _serial = serial();
    let f = fixture(&url);
    let _cleanup = mssql_scope(&f);
    script(
        &f,
        ACTIONS,
        "CREATE TABLE dbo.t_ok(id int); CREATE TABLE dbo.t_parent(id int PRIMARY KEY); \
         CREATE TABLE dbo.t_child(pid int REFERENCES dbo.t_parent(id)); CREATE TABLE dbo.t_later(id int)",
    );
    assert_eq!(list_tables(&f, ACTIONS, "dbo"), names(&["t_child", "t_later", "t_ok", "t_parent"]));

    let plan: Vec<(String, String)> = ["t_ok", "t_parent", "t_later"]
        .iter()
        .map(|name| {
            let op = ObjectOp::DropTable { table: table(Some("dbo"), name), cascade: false };
            (name.to_string(), build_sql(&op_target(DatabaseType::SqlServer), &op).unwrap())
        })
        .collect();
    let progress: Rc<RefCell<Vec<BatchProgress>>> = Rc::default();
    let executor = f.executor.clone();
    let result = block(run_batch_table_drop(
        Some(DatabaseType::SqlServer),
        plan,
        move |sql| {
            let executor = executor.clone();
            async move { executor.execute_statement(&target(ACTIONS, None), sql, None, None).await.map(|_| ()) }
                .boxed_local()
        },
        |_| async { Err("a SQL Server batch runs one statement at a time".to_string()) }.boxed_local(),
        {
            let progress = progress.clone();
            move |step| progress.borrow_mut().push(step)
        },
    ))
    .expect("the batch runs");

    assert_eq!(result.succeeded, names(&["t_ok"]), "{result:?}");
    let failed = result.failed.expect("the second drop fails");
    assert!(failed.contains("t_parent"), "the error names the refused table: {failed}");
    assert_eq!(
        *progress.borrow(),
        vec![
            BatchProgress { completed: 1, total: 3, success: true },
            BatchProgress { completed: 2, total: 3, success: false },
        ]
    );
    assert_eq!(
        list_tables(&f, ACTIONS, "dbo"),
        names(&["t_child", "t_later", "t_parent"]),
        "t_ok is gone, nothing after the failure ran"
    );
}

/// Child drop of an index (`dropTableChildObjectSqlOptionsForNode`, `RH:2409-2421`).
#[test]
#[ignore]
fn mssql_drop_index_child() {
    let Some(url) = server_url("DBX_GPUI_TEST_MSSQL_URL") else { return };
    let _serial = serial();
    let f = fixture(&url);
    let _cleanup = mssql_scope(&f);
    script(&f, ACTIONS, "CREATE TABLE dbo.t(id int, v int); CREATE INDEX ix_v ON dbo.t(v)");
    let index_count = || {
        read_n(
            &f,
            ACTIONS,
            "SELECT COUNT(*) AS n FROM sys.indexes WHERE name = 'ix_v' AND object_id = OBJECT_ID('dbo.t')",
        )
    };
    assert_eq!(index_count(), "1");

    let op = ObjectOp::DropChild {
        object_type: TableChildObjectType::Index,
        schema: Some("dbo".into()),
        table_name: "t".into(),
        name: "ix_v".into(),
    };
    run_op(&f, ACTIONS, DatabaseType::SqlServer, &op).expect("DROP INDEX");
    assert_eq!(index_count(), "0");
    assert_eq!(list_tables(&f, ACTIONS, "dbo"), names(&["t"]), "only the index went");
}

/// Create Schema on a SQL Server database row (`RH:4210-4241`: the database row holds the objects), then drop.
#[test]
#[ignore]
fn mssql_create_schema() {
    let Some(url) = server_url("DBX_GPUI_TEST_MSSQL_URL") else { return };
    let _serial = serial();
    let f = fixture(&url);
    let _cleanup = mssql_scope(&f);
    let schema_count = || read_n(&f, ACTIONS, "SELECT COUNT(*) AS n FROM sys.schemas WHERE name = 'dbx_p32_s'");

    let create = build_create_schema_sql(SchemaNameSqlOptions {
        database_type: Some(DatabaseType::SqlServer),
        name: "dbx_p32_s".into(),
    })
    .unwrap();
    script(&f, ACTIONS, &create);
    assert_eq!(schema_count(), "1");

    let drop = build_drop_schema_sql(SchemaNameSqlOptions {
        database_type: Some(DatabaseType::SqlServer),
        name: "dbx_p32_s".into(),
    });
    script(&f, ACTIONS, &drop);
    assert_eq!(schema_count(), "0");
}
