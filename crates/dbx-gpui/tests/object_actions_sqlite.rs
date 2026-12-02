//! The P3.2 object actions against a real SQLite file (ruling R10; runs, no `#[ignore]`): drop, truncate and
//! empty through `objects::ops`, the batch drop through the real `Executor` (`SqlRunner::execute_multi`), the
//! duplicate plan, the paste (structure and data), the SQLite attach and the backup / restore round trip.
//! Every case is checked through `dbx_core::schema` (`list_tables_core`, `get_columns_core`) or a read-back
//! query, never through the SQL text. Temp data dirs and temp SQLite files only.
//!
//! Where the real code path needs a GPUI window (the Open / Save panels), the test drives the call the action
//! makes after the panel: `dbx_app::sqlite_backup::*` for backup / restore, the `ATTACH` statement for attach.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use dbx_core::db_admin_sql::{build_sqlite_attach_database_sql, DatabaseObjectType, SqliteAttachDatabaseSqlOptions};
use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connections::connect_flow::{PasswordAnswer, PasswordPrompter};
use dbx_gpui::objects::batch::{run_batch_table_drop, BatchProgress};
use dbx_gpui::objects::clipboard::{
    run_table_paste, ClipboardContext, PasteEntry, PasteOps, PasteTableMode, TableClipboardEntry,
};
use dbx_gpui::objects::db_admin::result_column_value;
use dbx_gpui::objects::duplicate::{
    build_duplicate_table_structure_plan, CoreMetadataSource, DuplicatePlan, DuplicatePlanOptions,
};
use dbx_gpui::objects::ops::{build_sql, ObjectOp, OpTarget, TableRef};
use dbx_gpui::query::executor::{Executor, QueryTarget};
use dbx_gpui::query::guarded::{Guarded, SqlRunner};
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services::{self, Services};
use futures::future::{BoxFuture, LocalBoxFuture};
use futures::FutureExt as _;
use serde_json::json;
use tempfile::TempDir;

struct NoPrompt;

impl PasswordPrompter for NoPrompt {
    fn request(&self, _: String, _: String) -> BoxFuture<'static, Option<PasswordAnswer>> {
        Box::pin(async { None })
    }
}

struct Fixture {
    dir: TempDir,
    services: Services,
    executor: Executor,
}

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

/// Runs `future` on the dbx-core runtime (a worker thread, big stack) and waits for it.
fn on_runtime<T: Send + 'static>(future: impl std::future::Future<Output = T> + Send + 'static) -> T {
    let runtime = services::runtime().expect("runtime");
    runtime.block_on(runtime.spawn(future)).expect("runtime task")
}

fn sqlite_config(id: &str, file: &Path) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": id, "name": format!("Conn {id}"), "db_type": "sqlite", "host": file.to_string_lossy(), "port": 0,
        "username": "", "password": "",
    }))
    .expect("sqlite config")
}

/// A temp data dir, services and a saved SQLite connection `c1` on `<dir>/main.sqlite`, connected.
fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("temp dir");
    let store: Arc<Mutex<dyn SecretStore>> = Arc::new(Mutex::new(MemorySecretStore::default()));
    let services = services::open_with_secrets(AppPaths::at(dir.path().join("data")), store).expect("services");
    let file = dir.path().join("main.sqlite");
    std::fs::File::create(&file).expect("create the sqlite file");
    block(services.connections().upsert(sqlite_config("c1", &file))).expect("save connection");
    let executor = Executor::from_services(&services, Arc::new(NoPrompt));
    block(executor.ensure_connected("c1")).expect("connect");
    Fixture { dir, services, executor }
}

fn target(database: &str) -> QueryTarget {
    QueryTarget { connection_id: "c1".into(), database: database.into(), schema: None, catalog: None }
}

fn op_target() -> OpTarget {
    OpTarget { db_type: DatabaseType::Sqlite, driver_profile: None, identifier_quote: None }
}

fn table(name: &str) -> TableRef {
    TableRef { schema: None, name: name.into() }
}

fn exec(f: &Fixture, sql: &str) {
    block(f.executor.execute_script(&target("main"), sql.to_string())).unwrap_or_else(|error| panic!("{sql}: {error}"));
}

/// One op through the same two steps the sidebar takes: `objects::ops::build_sql`, then the statement run.
fn run_op(f: &Fixture, op: &ObjectOp) {
    let sql = build_sql(&op_target(), op).expect("op sql");
    block(f.executor.execute_statement(&target("main"), sql.clone(), None, Some(60)))
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
}

/// `dbx_core::schema::list_tables_core` for the `main` schema: the table and view names, sorted.
fn tables(f: &Fixture) -> Vec<String> {
    let state = f.services.state.clone();
    let list = on_runtime(async move {
        dbx_core::schema::list_tables_core(&state, "c1", "main", "main", None, None, None, None, None).await
    })
    .expect("list tables");
    let mut names: Vec<String> = list.into_iter().map(|table| table.name).collect();
    names.sort();
    names
}

/// `dbx_core::schema::get_columns_core`: the column names in order.
fn columns(f: &Fixture, name: &str) -> Vec<String> {
    let state = f.services.state.clone();
    let name = name.to_string();
    on_runtime(async move { dbx_core::schema::get_columns_core(&state, "c1", "main", "main", &name).await })
        .expect("columns")
        .into_iter()
        .map(|column| column.name)
        .collect()
}

fn count(f: &Fixture, database: &str, qualified_table: &str) -> String {
    let sql = format!("SELECT COUNT(*) AS n FROM {qualified_table}");
    let result = block(f.executor.query_rows(&target(database), sql, Some(1))).expect("count");
    result_column_value(&result, &["n"])
}

fn strings(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

// ---------------------------------------------------------------------------------------- single ops

/// `ObjectOp::{Truncate, Empty, DropTable, DropObject}` run against the file: truncate and empty leave the
/// table with no rows, a drop removes it from the schema (`TM:463-516`, `RH:3236-3250`).
#[test]
fn sqlite_drop_truncate_empty_change_the_file() {
    let f = fixture();
    exec(
        &f,
        "CREATE TABLE a(id INTEGER PRIMARY KEY, v TEXT); INSERT INTO a VALUES (1,'x'),(2,'y'); \
         CREATE TABLE b(id INTEGER PRIMARY KEY); INSERT INTO b VALUES (1),(2),(3); \
         CREATE TABLE c(id INTEGER PRIMARY KEY); INSERT INTO c VALUES (1); \
         CREATE VIEW vw AS SELECT id FROM a;",
    );
    assert_eq!(tables(&f), strings(&["a", "b", "c", "vw"]));

    run_op(&f, &ObjectOp::Truncate { table: table("a"), cascade: false });
    assert_eq!(count(&f, "main", "\"a\""), "0");
    assert_eq!(columns(&f, "a"), strings(&["id", "v"]), "truncate keeps the table");

    run_op(&f, &ObjectOp::Empty { table: table("b") });
    assert_eq!(count(&f, "main", "\"b\""), "0");
    assert!(tables(&f).contains(&"b".to_string()));

    run_op(&f, &ObjectOp::DropTable { table: table("c"), cascade: false });
    assert_eq!(tables(&f), strings(&["a", "b", "vw"]));

    run_op(
        &f,
        &ObjectOp::DropObject {
            object_type: DatabaseObjectType::View,
            schema: None,
            name: "vw".into(),
            signature: None,
        },
    );
    assert_eq!(tables(&f), strings(&["a", "b"]));
}

// ------------------------------------------------------------------------------------------ batch

/// The sidebar's batch drop on SQLite: `run_batch_table_drop` over the real `SqlRunner for Executor`
/// (`execute_multi`, the progress bridge and `statement_outcomes`). SQLite is not an atomic-indexless
/// type, so every statement must come back indexed, or the batch fails closed (review B, Important 1).
#[test]
fn sqlite_batch_drop_reports_indexed_outcomes_through_executor() {
    let f = fixture();
    exec(&f, "CREATE TABLE t1(id INTEGER); CREATE TABLE t2(id INTEGER); CREATE TABLE t3(id INTEGER);");

    let progress: Rc<RefCell<Vec<BatchProgress>>> = Rc::default();
    let runner: Rc<dyn SqlRunner> = Rc::new(f.executor.clone());
    let plan: Vec<(String, String)> = ["t1", "t2"]
        .iter()
        .map(|name| {
            let sql = build_sql(&op_target(), &ObjectOp::DropTable { table: table(name), cascade: false }).unwrap();
            (name.to_string(), sql)
        })
        .collect();
    let result = block(run_batch_table_drop(
        Some(DatabaseType::Sqlite),
        plan,
        |_| async { Err("a SQLite batch never runs one statement at a time".to_string()) }.boxed_local(),
        {
            let (runner, progress) = (runner.clone(), progress.clone());
            move |sql| {
                let on_progress: Rc<dyn Fn(BatchProgress)> = Rc::new(move |step| progress.borrow_mut().push(step));
                runner.execute_multi(&target("main"), sql, on_progress)
            }
        },
        |_| {},
    ))
    .expect("the batch runs");
    assert_eq!(result.failed, None, "{result:?}");
    assert_eq!(result.succeeded, strings(&["t1", "t2"]));
    assert_eq!(tables(&f), strings(&["t3"]));

    let seen = progress.borrow();
    assert_eq!(seen.len(), 2, "one progress step per statement: {seen:?}");
    assert!(seen.iter().all(|step| step.success && step.total == 2));
    assert_eq!(seen.last().map(|step| step.completed), Some(2));
}

/// A statement that fails mid-batch: the earlier drop is reported as succeeded, the failure names the error
/// and nothing after it ran (the sidebar closes the tab of `succeeded` only).
#[test]
fn sqlite_batch_drop_attributes_a_mid_batch_failure() {
    let f = fixture();
    exec(&f, "CREATE TABLE keep(id INTEGER); CREATE TABLE gone(id INTEGER); CREATE TABLE later(id INTEGER);");
    let runner: Rc<dyn SqlRunner> = Rc::new(f.executor.clone());
    let plan = vec![
        ("gone".to_string(), "DROP TABLE \"gone\"".to_string()),
        ("missing".to_string(), "DROP TABLE \"dbx_p32_missing\"".to_string()),
        ("later".to_string(), "DROP TABLE \"later\"".to_string()),
    ];
    let result = block(run_batch_table_drop(
        Some(DatabaseType::Sqlite),
        plan,
        |_| async { Err("not used".to_string()) }.boxed_local(),
        move |sql| runner.execute_multi(&target("main"), sql, Rc::new(|_| {})),
        |_| {},
    ))
    .expect("the batch runs");
    assert_eq!(result.succeeded, strings(&["gone"]), "{result:?}");
    assert!(result.failed.is_some(), "{result:?}");
    assert_eq!(tables(&f), strings(&["keep", "later"]), "the statement after the failure did not run");
}

// ------------------------------------------------------------------------------------- duplicate

/// `build_duplicate_table_structure_plan` on SQLite, executed: the copy has the source's columns and no rows.
#[test]
fn sqlite_duplicate_plan_creates_the_copy() {
    let f = fixture();
    exec(&f, "CREATE TABLE src(id INTEGER PRIMARY KEY, name TEXT NOT NULL); INSERT INTO src VALUES (1,'a'),(2,'b');");
    let metadata = CoreMetadataSource::new(f.services.clone(), f.executor.clone(), "c1", "main", None);
    let plan = block(build_duplicate_table_structure_plan(
        DuplicatePlanOptions {
            database_type: Some(DatabaseType::Sqlite),
            schema: None,
            source_name: "src".into(),
            target_name: "src_copy".into(),
            table_comment: None,
            identifier_quote: None,
            source_columns: None,
        },
        &metadata,
    ))
    .expect("plan");
    assert!(!plan.execute_as_script, "SQLite has no comment statements: {}", plan.sql);
    block(f.executor.execute_statement(&target("main"), plan.sql.clone(), None, Some(60)))
        .unwrap_or_else(|error| panic!("{}: {error}", plan.sql));

    assert_eq!(tables(&f), strings(&["src", "src_copy"]));
    assert_eq!(columns(&f, "src_copy"), strings(&["id", "name"]));
    assert_eq!(count(&f, "main", "\"src_copy\""), "0", "structure only");
    assert_eq!(count(&f, "main", "\"src\""), "2", "the source is untouched");
}

// ---------------------------------------------------------------------------------------- paste

/// What the workspace answers `PasteOps` with, over the real executor and dbx-core on this file.
struct FileOps {
    services: Services,
    executor: Executor,
}

impl PasteOps for FileOps {
    fn structure_plan(&self, entry: &PasteEntry) -> LocalBoxFuture<'static, Result<DuplicatePlan, String>> {
        let metadata = CoreMetadataSource::new(
            self.services.clone(),
            self.executor.clone(),
            entry.source.context.connection_id.clone(),
            entry.source.context.database.clone(),
            None,
        );
        let options = DuplicatePlanOptions {
            database_type: Some(DatabaseType::Sqlite),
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
        let state = self.services.state.clone();
        let (id, database) = (entry.source.context.connection_id.clone(), entry.source.context.database.clone());
        let name = entry.source.table_name.clone();
        async move {
            let runtime = services::runtime()?;
            runtime
                .spawn(async move { dbx_core::schema::get_columns_core(&state, &id, &database, "main", &name).await })
                .await
                .map_err(|error| error.to_string())?
        }
        .boxed_local()
    }

    fn run(&self, entry: &PasteEntry, sql: String, script: bool) -> LocalBoxFuture<'static, Guarded<i64>> {
        let executor = self.executor.clone();
        let target = target(&entry.source.context.database);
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

/// `run_table_paste` with Structure and Data on SQLite: the copy has the columns and every row.
#[test]
fn sqlite_paste_structure_and_data_copies_rows() {
    let f = fixture();
    exec(&f, "CREATE TABLE src(id INTEGER PRIMARY KEY, name TEXT); INSERT INTO src VALUES (1,'a'),(2,'b'),(3,NULL);");
    let entry = PasteEntry {
        source: TableClipboardEntry {
            context: ClipboardContext { connection_id: "c1".into(), database: "main".into(), schema: None },
            table_name: "src".into(),
            table_comment: None,
        },
        target_name: "src_paste".into(),
    };
    let ops = FileOps { services: f.services.clone(), executor: f.executor.clone() };
    let report =
        block(run_table_paste(vec![entry], PasteTableMode::StructureAndData, true, Some("sqlite"), None, &ops));
    assert_eq!((report.succeeded, report.failed), (1, 0), "{report:?}");
    assert!(report.mutated && !report.cancelled);

    assert_eq!(tables(&f), strings(&["src", "src_paste"]));
    assert_eq!(columns(&f, "src_paste"), strings(&["id", "name"]));
    assert_eq!(count(&f, "main", "\"src_paste\""), "3");
    let names =
        block(f.executor.query_rows(&target("main"), "SELECT name FROM \"src_paste\" WHERE id = 2".into(), Some(1)))
            .expect("row");
    assert_eq!(result_column_value(&names, &["name"]), "b");
}

// ---------------------------------------------------------------------------------------- attach

/// `attachSqliteDatabaseFile` (`RH:3984-4027`): `ATTACH` on `""`, then the attached schema is readable. The
/// read runs on `""` (the attach's own target) and on `main` (the target a table tab uses), because the
/// attach must not bind just one pooled connection (review B, Important 1).
#[test]
fn sqlite_attach_then_query_attached_schema() {
    let f = fixture();
    exec(&f, "CREATE TABLE local_t(id INTEGER);");
    let other: PathBuf = f.dir.path().join("sales.sqlite");
    {
        let side = rusqlite::Connection::open(&other).expect("create the second file");
        side.execute_batch("CREATE TABLE orders(id INTEGER, total REAL); INSERT INTO orders VALUES (1, 9.5), (2, 20);")
            .expect("seed");
    }

    let sql = build_sqlite_attach_database_sql(SqliteAttachDatabaseSqlOptions {
        path: other.to_string_lossy().into_owned(),
        name: "sales".into(),
    });
    block(f.executor.execute_statement(&target(""), sql.clone(), None, Some(60)))
        .unwrap_or_else(|error| panic!("{sql}: {error}"));

    assert_eq!(count(&f, "", "\"sales\".\"orders\""), "2");
    assert_eq!(count(&f, "main", "\"sales\".\"orders\""), "2", "visible to another pooled connection too");
    let list = block(f.executor.query_rows(&target("main"), "PRAGMA database_list".into(), None)).expect("list");
    let names: Vec<String> =
        list.rows.iter().filter_map(|row| row.get(1).and_then(|cell| cell.as_str()).map(str::to_string)).collect();
    assert!(names.contains(&"sales".to_string()), "{names:?}");
    assert_eq!(tables(&f), strings(&["local_t"]), "the main schema is unchanged");
}

// ----------------------------------------------------------------------------------- backup / restore

/// The calls `run_sqlite_backup` and `run_sqlite_restore` make after the file panels: back the open
/// database up, change it, restore the copy and read the schema back through `dbx_core::schema`.
#[test]
fn sqlite_backup_restore_round_trip_via_workspace_actions() {
    let f = fixture();
    exec(&f, "CREATE TABLE t(id INTEGER); INSERT INTO t VALUES (1),(2),(3);");
    let backup = f.dir.path().join("backup.sqlite").to_string_lossy().into_owned();

    let state = f.services.state.clone();
    let destination = backup.clone();
    on_runtime(async move { dbx_app::sqlite_backup::backup_sqlite_database(&state, "c1", destination).await })
        .expect("backup");
    {
        let copy = rusqlite::Connection::open(&backup).expect("open the backup");
        let rows: i64 = copy.query_row("SELECT COUNT(*) FROM t", [], |row| row.get(0)).expect("count");
        assert_eq!(rows, 3, "the backup is a full copy");
    }

    exec(&f, "DROP TABLE t; CREATE TABLE other(id INTEGER);");
    assert_eq!(tables(&f), strings(&["other"]));

    let state = f.services.state.clone();
    let source = backup.clone();
    on_runtime(async move { dbx_app::sqlite_backup::restore_sqlite_database(&state, "c1", &source).await })
        .expect("restore");
    assert_eq!(tables(&f), strings(&["t"]), "the restore replaced the schema");
    assert_eq!(count(&f, "main", "\"t\""), "3");
}
