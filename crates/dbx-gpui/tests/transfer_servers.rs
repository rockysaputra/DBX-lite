//! P3.9 Task 7: a MySQL to PostgreSQL transfer through `AppTransferBackend` (`start`,
//! `preview_ownership`), the code the Data Transfer dialog's runner drives. `#[ignore]`: the tests read
//! `DBX_GPUI_TEST_MYSQL_URL` and `DBX_GPUI_TEST_PG_URL` (throwaway containers on 127.0.0.1) and skip when
//! one is unset. They run at Build 4.
//!
//! The source is the MySQL database `dbx_p39_src` (two tables with a foreign key), the target the schema
//! `dbx_p39_dst` of the PostgreSQL database. Both are created and dropped by the test, also when an
//! assertion fails, and the tests hold `SERIAL`.

use std::sync::{Arc, Mutex, MutexGuard};

use dbx_app::transfer::{TransferProgress, TransferRequest, TransferStatus};
use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connections::connect_flow::{PasswordAnswer, PasswordPrompter};
use dbx_gpui::connections::form::{ConnectionForm, GlobalTimeouts};
use dbx_gpui::connections::submit::connection_config_for_submit;
use dbx_gpui::data_transfer::backend::{AppTransferBackend, TransferBackend};
use dbx_gpui::query::executor::{Executor, QueryTarget};
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services::{self, Services};
use futures::future::BoxFuture;
use futures::StreamExt as _;
use serde_json::json;
use tempfile::TempDir;

const GLOBAL: GlobalTimeouts = GlobalTimeouts { connect_secs: 10, query_secs: 60 };
const SOURCE_DATABASE: &str = "dbx_p39_src";
const TARGET_SCHEMA: &str = "dbx_p39_dst";

static SERIAL: Mutex<()> = Mutex::new(());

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

struct Fixture {
    _dir: TempDir,
    _serial: MutexGuard<'static, ()>,
    services: Services,
    executor: Executor,
    pg_database: String,
}

impl Fixture {
    fn mysql(&self, sql: &str) {
        block(self.executor.execute_script(&target("mysql", "", None), sql.to_string()))
            .unwrap_or_else(|error| panic!("{sql}: {error}"));
    }

    fn pg(&self, sql: &str) {
        block(self.executor.execute_script(&target("pg", &self.pg_database, None), sql.to_string()))
            .unwrap_or_else(|error| panic!("{sql}: {error}"));
    }

    /// `select count(*)` of a MySQL table.
    fn mysql_count(&self, table: &str) -> i64 {
        let sql = format!("SELECT count(*) AS n FROM {SOURCE_DATABASE}.{table}");
        count(block(self.executor.query_rows(&target("mysql", SOURCE_DATABASE, None), sql, Some(1))))
    }

    /// `select count(*)` of a PostgreSQL table of the target schema.
    fn pg_count(&self, table: &str) -> i64 {
        let sql = format!("SELECT count(*) AS n FROM {TARGET_SCHEMA}.{table}");
        count(block(self.executor.query_rows(&target("pg", &self.pg_database, Some(TARGET_SCHEMA)), sql, Some(1))))
    }

    fn drop_all(&self) {
        let _ = block(
            self.executor
                .execute_script(&target("mysql", "", None), format!("DROP DATABASE IF EXISTS {SOURCE_DATABASE}")),
        );
        let _ = block(self.executor.execute_script(
            &target("pg", &self.pg_database, None),
            format!("DROP SCHEMA IF EXISTS {TARGET_SCHEMA} CASCADE"),
        ));
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.drop_all();
    }
}

fn count(result: Result<dbx_core::db::QueryResult, String>) -> i64 {
    let result = result.expect("count");
    let cell = &result.rows[0][0];
    cell.as_i64().or_else(|| cell.as_str().and_then(|text| text.parse().ok())).expect("a number")
}

fn target(connection: &str, database: &str, schema: Option<&str>) -> QueryTarget {
    QueryTarget {
        connection_id: connection.into(),
        database: database.into(),
        schema: schema.map(str::to_string),
        catalog: None,
    }
}

fn config_from_url(id: &str, url: &str) -> ConnectionConfig {
    let mut form = ConnectionForm::new_default(GLOBAL, false);
    form.url_input = url.to_string();
    form.apply_url().unwrap_or_else(|error| panic!("the URL does not parse: {error}"));
    let mut random = || 7u32;
    connection_config_for_submit(&form, id, &mut random).unwrap_or_else(|error| panic!("submit: {error:?}")).config
}

/// Saved connections `mysql` and `pg`, both connected, the source database with its two tables and the
/// empty target schema.
fn fixture(mysql_url: &str, pg_url: &str) -> Fixture {
    let serial = SERIAL.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = tempfile::tempdir().expect("temp data dir");
    let store: Arc<Mutex<dyn SecretStore>> = Arc::new(Mutex::new(MemorySecretStore::default()));
    let services = services::open_with_secrets(AppPaths::at(dir.path().join("data")), store).expect("services");
    let pg_config = config_from_url("pg", pg_url);
    let pg_database = pg_config.database.clone().filter(|name| !name.is_empty()).unwrap_or_else(|| "postgres".into());
    for config in [config_from_url("mysql", mysql_url), pg_config] {
        block(services.connections().upsert(config)).expect("save connection");
    }
    let executor = Executor::from_services(&services, Arc::new(NoPrompt));
    for id in ["mysql", "pg"] {
        block(executor.ensure_connected(id)).expect("connect");
    }
    let fixture = Fixture { _dir: dir, _serial: serial, services, executor, pg_database };
    fixture.drop_all();
    fixture.mysql(&format!(
        "CREATE DATABASE {SOURCE_DATABASE}; \
         CREATE TABLE {SOURCE_DATABASE}.parents (id INT PRIMARY KEY, name VARCHAR(40)) ENGINE=InnoDB; \
         CREATE TABLE {SOURCE_DATABASE}.children (id INT PRIMARY KEY, parent_id INT NOT NULL, label VARCHAR(40), \
           CONSTRAINT fk_children_parent FOREIGN KEY (parent_id) REFERENCES {SOURCE_DATABASE}.parents(id)) ENGINE=InnoDB; \
         INSERT INTO {SOURCE_DATABASE}.parents VALUES (1,'a'),(2,'b'),(3,'c'); \
         INSERT INTO {SOURCE_DATABASE}.children VALUES (10,1,'x'),(11,1,'y'),(12,2,'z'),(13,3,'w');"
    ));
    fixture.pg(&format!("CREATE SCHEMA {TARGET_SCHEMA}"));
    fixture
}

fn request(f: &Fixture, id: &str, rebuild: bool) -> TransferRequest {
    serde_json::from_value(json!({
        "transferId": id,
        "sourceConnectionId": "mysql", "sourceDatabase": SOURCE_DATABASE, "sourceSchema": SOURCE_DATABASE,
        "sourceCatalog": null,
        "targetConnectionId": "pg", "targetDatabase": f.pg_database, "targetSchema": TARGET_SCHEMA,
        "targetCatalog": null,
        "tables": ["parents", "children"], "createTable": true, "content": "structureAndData", "mode": "append",
        "batchSize": 2, "dropTargetBeforeCreate": rebuild,
    }))
    .expect("request")
}

fn backend(f: &Fixture) -> AppTransferBackend {
    AppTransferBackend::new(f.services.clone(), Executor::from_services(&f.services, Arc::new(NoPrompt)))
}

/// Starts the transfer and drains its progress to the end: the events, in order.
fn run(f: &Fixture, request: TransferRequest) -> Vec<TransferProgress> {
    let (sender, mut events) = futures::channel::mpsc::unbounded();
    let backend = backend(f);
    block(async move {
        backend.start(request, sender).await.expect("the gates passed");
        let mut seen = Vec::new();
        while let Some(event) = events.next().await {
            let terminal = event.terminal;
            seen.push(event);
            if terminal {
                break;
            }
        }
        seen
    })
}

#[test]
#[ignore]
fn mysql_to_postgres_structure_and_data() {
    let (Some(mysql), Some(pg)) = (server_url("DBX_GPUI_TEST_MYSQL_URL"), server_url("DBX_GPUI_TEST_PG_URL")) else {
        return;
    };
    let f = fixture(&mysql, &pg);
    let events = run(&f, request(&f, "p39-structure-and-data", false));
    let last = events.last().expect("a terminal event");
    assert!(last.terminal, "the run ends with a terminal event");
    assert!(matches!(last.status, TransferStatus::Done), "task Done, got {:?} ({:?})", last.status, last.error);
    assert_eq!(f.pg_count("parents"), f.mysql_count("parents"), "parents row counts equal");
    assert_eq!(f.pg_count("children"), f.mysql_count("children"), "children row counts equal");
    assert_eq!((f.pg_count("parents"), f.pg_count("children")), (3, 4));
}

#[test]
#[ignore]
fn mysql_to_postgres_rebuild_previews_plan() {
    let (Some(mysql), Some(pg)) = (server_url("DBX_GPUI_TEST_MYSQL_URL"), server_url("DBX_GPUI_TEST_PG_URL")) else {
        return;
    };
    let f = fixture(&mysql, &pg);
    // The target tables exist from a first transfer, so the plan renames them to backups.
    let first = run(&f, request(&f, "p39-first", false));
    assert!(matches!(first.last().map(|event| &event.status), Some(TransferStatus::Done)), "{first:?}");

    let preview = block(backend(&f).preview_ownership(request(&f, "p39-preview", true))).expect("preview");
    let rebuild = preview.rebuild.expect("a rebuild preview carries the plan");
    assert!(!rebuild.sql.trim().is_empty(), "the plan has SQL");
    assert_eq!(rebuild.tables.len(), 2);
    assert!(rebuild.tables.iter().all(|table| table.backup_table.is_some()), "existing targets get a backup name");
    // Previewing runs no DDL.
    assert_eq!(f.pg_count("parents"), 3);
}
