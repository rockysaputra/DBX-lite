//! The table import wizard's real files against a temp SQLite database (P3.9 Task 4; runs at Build 4, no
//! `#[ignore]`): `AppTableImportBackend` previews and imports CSV (GBK), a two-sheet XLSX batch, a JSON
//! array of arrays, a SQL dump and a truncate-then-import. The requests are built by the same
//! `ImportWizard` the dialog uses. Every result is read back with a query. Temp data dirs only.

use std::sync::{Arc, Mutex};

use dbx_app::table_import::{TableImportPreview, TableImportSummary};
use dbx_core::db::ColumnInfo;
use dbx_core::models::connection::ConnectionConfig;
use dbx_core::table_import::{TableImportJsonShape, TableImportMode, TableImportSourceFormat, TableImportTextEncoding};
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connections::connect_flow::{PasswordAnswer, PasswordPrompter};
use dbx_gpui::objects::db_admin::result_column_value;
use dbx_gpui::query::executor::{Executor, QueryTarget};
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services::{self, Services};
use dbx_gpui::table_import::backend::{AppTableImportBackend, TableImportBackend};
use dbx_gpui::table_import::model::{ImportWizard, TableImportPrefill, TargetMode};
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

struct Fixture {
    dir: TempDir,
    services: Services,
    executor: Executor,
    backend: AppTableImportBackend,
    config: ConnectionConfig,
}

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("temp dir");
    let store: Arc<Mutex<dyn SecretStore>> = Arc::new(Mutex::new(MemorySecretStore::default()));
    let services = services::open_with_secrets(AppPaths::at(dir.path().join("data")), store).expect("services");
    let file = dir.path().join("main.sqlite");
    std::fs::File::create(&file).expect("create the sqlite file");
    let config: ConnectionConfig = serde_json::from_value(json!({
        "id": "c1", "name": "Conn c1", "db_type": "sqlite", "host": file.to_string_lossy(), "port": 0,
        "username": "", "password": "",
    }))
    .expect("sqlite config");
    block(services.connections().upsert(config.clone())).expect("save connection");
    let executor = Executor::from_services(&services, Arc::new(NoPrompt));
    block(executor.ensure_connected("c1")).expect("connect");
    let backend = AppTableImportBackend::new(executor.clone(), &services);
    Fixture { dir, services, executor, backend, config }
}

fn target() -> QueryTarget {
    QueryTarget { connection_id: "c1".into(), database: "main".into(), schema: None, catalog: None }
}

fn prefill(table: Option<&str>) -> TableImportPrefill {
    TableImportPrefill {
        connection_id: "c1".into(),
        database: "main".into(),
        schema: Some("main".into()),
        table: table.map(str::to_string),
    }
}

fn wizard(f: &Fixture, table: Option<&str>) -> ImportWizard {
    ImportWizard::new(prefill(table), Some(&f.config))
}

fn write(f: &Fixture, name: &str, bytes: &[u8]) -> String {
    let path = f.dir.path().join(name);
    std::fs::write(&path, bytes).expect("write source");
    path.to_string_lossy().into_owned()
}

fn scalar(f: &Fixture, sql: &str) -> String {
    let result = block(f.executor.query_rows(&target(), sql.to_string(), Some(1)))
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
    result_column_value(&result, &["v"])
}

fn exec(f: &Fixture, sql: &str) {
    block(f.executor.execute_script(&target(), sql.to_string())).unwrap_or_else(|error| panic!("{sql}: {error}"));
}

fn column_names(f: &Fixture, table: &str) -> Vec<String> {
    let state = f.services.state.clone();
    let table = table.to_string();
    let runtime = services::runtime().expect("runtime");
    let columns: Vec<ColumnInfo> = runtime
        .block_on(
            runtime
                .spawn(async move { dbx_core::schema::get_columns_core(&state, "c1", "main", "main", &table).await }),
        )
        .expect("task")
        .expect("columns");
    columns.into_iter().map(|column| column.name).collect()
}

/// The preview of `path` as the wizard asks for it, applied to the wizard like the dialog does.
fn preview(f: &Fixture, wizard: &mut ImportWizard, path: &str) -> TableImportPreview {
    let request = wizard.preview_request(path, wizard.source_format, &wizard.selected_sheet.clone());
    let preview = block(f.backend.preview(request)).expect("preview");
    wizard.assign_source(path);
    let id = wizard.begin(dbx_gpui::table_import::model::Load::Preview);
    wizard.finish_preview(id, Ok(preview.clone()));
    preview
}

fn import(f: &Fixture, wizard: &ImportWizard) -> TableImportSummary {
    let request = wizard.single_request("import-1", None).expect("the import is ready");
    let (sender, mut events) = mpsc::unbounded();
    let summary = block(f.backend.import(request, sender)).expect("import");
    while events.try_recv().is_ok() {}
    summary
}

#[test]
fn csv_gbk_auto_detects_and_imports() {
    let f = fixture();
    // `id,名字\n1,张三\n` in GBK.
    let path = write(&f, "people.csv", b"id,\xC3\xFB\xD7\xD6\n1,\xD5\xC5\xC8\xFD\n");
    let mut wizard = wizard(&f, None);
    let preview = preview(&f, &mut wizard, &path);
    assert_eq!(preview.effective_encoding, Some(TableImportTextEncoding::Gbk));
    assert_eq!(preview.columns, ["id", "名字"]);
    wizard.set_new_table_name("people");
    let summary = import(&f, &wizard);
    assert_eq!(summary.rows_imported, 1);
    assert_eq!(scalar(&f, "SELECT \"名字\" AS v FROM people"), "张三");
}

#[test]
fn xlsx_two_sheets_batch_creates_two_tables() {
    let f = fixture();
    let sheet = |name: &str, rows: usize| -> dbx_core::xlsx_export::XlsxWorksheetData {
        serde_json::from_value(json!({
            "sheetName": name,
            "columns": ["id", "label"],
            "rows": (1..=rows).map(|n| json!([n, format!("{name}-{n}")])).collect::<Vec<_>>(),
        }))
        .expect("sheet")
    };
    let bytes =
        dbx_core::xlsx_export::build_xlsx_workbook_multi(&[sheet("users", 3), sheet("orders", 2)]).expect("workbook");
    let path = write(&f, "book.xlsx", &bytes);
    let mut wizard = wizard(&f, None);
    wizard.source_format = TableImportSourceFormat::Excel;
    wizard.begin_batch_prepare(&[TableImportSourceFormat::Excel]);
    let initial_request = wizard.source_preview_request(&path, None, TableImportSourceFormat::Excel, "");
    let initial = block(f.backend.preview(initial_request)).expect("preview");
    assert_eq!(initial.sheets, ["users", "orders"]);
    let mut used = std::collections::HashSet::new();
    for (sheet, effective) in ImportWizard::batch_task_sheets(TableImportSourceFormat::Excel, &initial) {
        let preview = if effective.is_empty() {
            initial.clone()
        } else {
            let request =
                wizard.source_preview_request(&path, Some(&initial), TableImportSourceFormat::Excel, &effective);
            block(f.backend.preview(request)).expect("sheet preview")
        };
        wizard.push_batch_task(&path, TableImportSourceFormat::Excel, &sheet, &effective, preview, &mut used);
    }
    wizard.finish_batch(Ok(()));
    let names: Vec<String> = wizard.batch_tasks.iter().map(|task| task.table_name.clone()).collect();
    assert_eq!(names, ["book_users", "book_orders"]);
    let mut rows = Vec::new();
    for index in 0..wizard.batch_tasks.len() {
        let request = wizard.batch_request(index, &format!("import-{index}"), None).expect("batch request");
        let (sender, _events) = mpsc::unbounded();
        rows.push(block(f.backend.import(request, sender)).expect("import").rows_imported);
    }
    assert_eq!(rows, [3, 2]);
    assert_eq!(scalar(&f, "SELECT COUNT(*) AS v FROM book_users"), "3");
    assert_eq!(scalar(&f, "SELECT COUNT(*) AS v FROM book_orders"), "2");
}

#[test]
fn json_arrays_import_as_numbered_columns() {
    let f = fixture();
    let path = write(&f, "rows.json", br#"[[1,"a"],[2,"b"],[3,"c"]]"#);
    let mut wizard = wizard(&f, None);
    wizard.source_format = TableImportSourceFormat::Json;
    wizard.json_shape = TableImportJsonShape::Arrays;
    let preview = preview(&f, &mut wizard, &path);
    assert_eq!(preview.columns, ["column_1", "column_2"]);
    wizard.set_new_table_name("rows");
    assert_eq!(import(&f, &wizard).rows_imported, 3);
    assert_eq!(scalar(&f, "SELECT COUNT(*) AS v FROM rows"), "3");
}

#[test]
fn sql_dump_inserts_import_with_sqlite_dialect() {
    let f = fixture();
    let path = write(&f, "dump.sql", b"INSERT INTO t (id, name) VALUES (1, 'a'), (2, 'b');");
    let mut wizard = wizard(&f, None);
    wizard.source_format = TableImportSourceFormat::Sql;
    let preview = preview(&f, &mut wizard, &path);
    assert_eq!(preview.columns, ["id", "name"]);
    wizard.set_new_table_name("t");
    assert_eq!(import(&f, &wizard).rows_imported, 2);
    assert_eq!(scalar(&f, "SELECT COUNT(*) AS v FROM t"), "2");
}

#[test]
fn existing_table_truncate_then_import_replaces_rows() {
    let f = fixture();
    exec(&f, "CREATE TABLE t(id INTEGER, name TEXT); INSERT INTO t VALUES (1,'old'),(2,'old');");
    let path = write(&f, "t.csv", b"id,name\n9,new\n");
    let mut wizard = wizard(&f, Some("t"));
    assert_eq!(wizard.target_mode, TargetMode::Existing);
    wizard.target_columns = {
        let state = f.services.state.clone();
        let runtime = services::runtime().expect("runtime");
        runtime
            .block_on(
                runtime
                    .spawn(async move { dbx_core::schema::get_columns_core(&state, "c1", "main", "main", "t").await }),
            )
            .expect("task")
            .expect("columns")
    };
    wizard.loaded_target_table_name = "t".into();
    let preview = preview(&f, &mut wizard, &path);
    assert_eq!(preview.columns, ["id", "name"]);
    wizard.selected_existing_table = "t".into();
    wizard.update_mapping("id", "id");
    wizard.update_mapping("name", "name");
    wizard.set_import_mode(true);
    assert!(matches!(wizard.import_mode, TableImportMode::Truncate));
    assert_eq!(import(&f, &wizard).rows_imported, 1);
    assert_eq!(scalar(&f, "SELECT COUNT(*) AS v FROM t"), "1");
    assert_eq!(scalar(&f, "SELECT name AS v FROM t"), "new");
    assert_eq!(column_names(&f, "t"), ["id", "name"]);
}
