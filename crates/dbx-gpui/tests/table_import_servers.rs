//! The table import wizard against a real PostgreSQL (P3.9 Task 4). Both tests are `#[ignore]`: they read
//! `DBX_GPUI_TEST_PG_URL` (`postgres://user:pass@127.0.0.1:port/db`), refuse any host other than
//! `127.0.0.1` / `localhost`, and skip with a message when it is unset. Each test creates
//! `dbx_p39_<test>` and drops it again, also when an assertion fails. Run at Build 4 on the OrbStack
//! container.

use std::sync::{Arc, Mutex};

use dbx_core::models::connection::ConnectionConfig;
use dbx_core::table_import::TableImportTextEncoding;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connections::connect_flow::{PasswordAnswer, PasswordPrompter};
use dbx_gpui::objects::db_admin::result_column_value;
use dbx_gpui::query::executor::{Executor, QueryTarget};
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services::{self, Services};
use dbx_gpui::table_import::backend::{AppTableImportBackend, TableImportBackend};
use dbx_gpui::table_import::model::{ImportWizard, Load, TableImportPrefill};
use futures::channel::mpsc;
use futures::future::BoxFuture;
use serde_json::json;
use tempfile::TempDir;

struct NoPrompt;

impl PasswordPrompter for NoPrompt {
    fn request(&self, _: String, _: String) -> BoxFuture<'static, Option<PasswordAnswer>> {
        Box::pin(async { None })
    }
}

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

struct Pg {
    dir: TempDir,
    services: Services,
    executor: Executor,
    backend: AppTableImportBackend,
    config: ConnectionConfig,
    table: String,
}

/// `None` (with a message) when the URL is unset; a non-local host is a panic.
fn connect(test: &str) -> Option<Pg> {
    let Ok(url) = std::env::var("DBX_GPUI_TEST_PG_URL") else {
        eprintln!("DBX_GPUI_TEST_PG_URL is unset: skipping {test}");
        return None;
    };
    let rest = url.split_once("://").expect("a url").1;
    let (credentials, location) = rest.rsplit_once('@').expect("user:pass@host");
    let (user, password) = credentials.split_once(':').unwrap_or((credentials, ""));
    let (host_port, database) = location.split_once('/').unwrap_or((location, "postgres"));
    let (host, port) = host_port.split_once(':').unwrap_or((host_port, "5432"));
    assert!(host == "127.0.0.1" || host == "localhost", "only a local server is allowed: {host}");
    let dir = tempfile::tempdir().expect("temp dir");
    let store: Arc<Mutex<dyn SecretStore>> = Arc::new(Mutex::new(MemorySecretStore::default()));
    let services = services::open_with_secrets(AppPaths::at(dir.path().join("data")), store).expect("services");
    let config: ConnectionConfig = serde_json::from_value(json!({
        "id": "pg", "name": "pg", "db_type": "postgres", "host": host, "port": port.parse::<u16>().expect("port"),
        "username": user, "password": password, "database": database,
    }))
    .expect("config");
    block(services.connections().upsert(config.clone())).expect("save connection");
    let executor = Executor::from_services(&services, Arc::new(NoPrompt));
    block(executor.ensure_connected("pg")).expect("connect");
    let backend = AppTableImportBackend::new(executor.clone(), &services);
    let table = format!("dbx_p39_{test}");
    let pg = Pg { dir, services, executor, backend, config, table };
    pg.exec(&format!("DROP TABLE IF EXISTS {}", pg.table));
    Some(pg)
}

impl Pg {
    fn target(&self) -> QueryTarget {
        QueryTarget {
            connection_id: "pg".into(),
            database: self.config.database.clone().unwrap_or_default(),
            schema: None,
            catalog: None,
        }
    }

    fn exec(&self, sql: &str) {
        block(self.executor.execute_script(&self.target(), sql.to_string()))
            .unwrap_or_else(|error| panic!("{sql}: {error}"));
    }

    fn scalar(&self, sql: &str) -> String {
        let result = block(self.executor.query_rows(&self.target(), sql.to_string(), Some(1))).expect("query");
        result_column_value(&result, &["v"])
    }

    fn wizard(&self, table: Option<&str>) -> ImportWizard {
        let prefill = TableImportPrefill {
            connection_id: "pg".into(),
            database: self.config.database.clone().unwrap_or_default(),
            schema: Some("public".into()),
            table: table.map(str::to_string),
        };
        ImportWizard::new(prefill, Some(&self.config))
    }

    fn preview(&self, wizard: &mut ImportWizard, name: &str, bytes: &[u8]) {
        let path = self.dir.path().join(name);
        std::fs::write(&path, bytes).expect("write source");
        let path = path.to_string_lossy().into_owned();
        let request = wizard.preview_request(&path, wizard.source_format, &wizard.selected_sheet.clone());
        let preview = block(self.backend.preview(request)).expect("preview");
        wizard.assign_source(&path);
        let id = wizard.begin(Load::Preview);
        wizard.finish_preview(id, Ok(preview));
    }

    fn import(&self, wizard: &ImportWizard) -> usize {
        let request = wizard.single_request("import-1", None).expect("ready");
        let (sender, _events) = mpsc::unbounded();
        block(self.backend.import(request, sender)).expect("import").rows_imported
    }
}

impl Drop for Pg {
    fn drop(&mut self) {
        let _ = &self.services;
        let sql = format!("DROP TABLE IF EXISTS {}", self.table);
        let _ = block(self.executor.execute_script(&self.target(), sql));
    }
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_PG_URL"]
fn csv_gbk_into_postgres() {
    let Some(pg) = connect("csv_gbk_into_postgres") else { return };
    let mut wizard = pg.wizard(None);
    pg.preview(&mut wizard, "people.csv", b"id,\xC3\xFB\xD7\xD6\n1,\xD5\xC5\xC8\xFD\n");
    assert_eq!(wizard.preview.as_ref().and_then(|p| p.effective_encoding), Some(TableImportTextEncoding::Gbk));
    wizard.set_new_table_name(&pg.table);
    assert_eq!(pg.import(&wizard), 1);
    assert_eq!(pg.scalar(&format!("SELECT \"名字\" AS v FROM {}", pg.table)), "张三");
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_PG_URL"]
fn xlsx_into_postgres_existing_table() {
    let Some(pg) = connect("xlsx_into_postgres_existing_table") else { return };
    pg.exec(&format!("CREATE TABLE {} (id integer, label text)", pg.table));
    let sheet: dbx_core::xlsx_export::XlsxWorksheetData = serde_json::from_value(json!({
        "sheetName": "s", "columns": ["id", "label"], "rows": [[1, "a"], [2, "b"]],
    }))
    .expect("sheet");
    let bytes = dbx_core::xlsx_export::build_xlsx_workbook_multi(&[sheet]).expect("workbook");
    let table = pg.table.clone();
    let mut wizard = pg.wizard(Some(&table));
    let state = pg.services.state.clone();
    let database = pg.config.database.clone().unwrap_or_default();
    let runtime = services::runtime().expect("runtime");
    wizard.target_columns =
        runtime
            .block_on(runtime.spawn(async move {
                dbx_core::schema::get_columns_core(&state, "pg", &database, "public", &table).await
            }))
            .expect("task")
            .expect("columns");
    wizard.loaded_target_table_name = pg.table.clone();
    wizard.source_format = dbx_core::table_import::TableImportSourceFormat::Excel;
    pg.preview(&mut wizard, "book.xlsx", &bytes);
    wizard.selected_existing_table = pg.table.clone();
    wizard.update_mapping("id", "id");
    wizard.update_mapping("label", "label");
    assert_eq!(pg.import(&wizard), 2);
    assert_eq!(pg.scalar(&format!("SELECT COUNT(*) AS v FROM {}", pg.table)), "2");
}
