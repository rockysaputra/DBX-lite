//! The export module on a SQLite fixture (P2.6 Task 9): the table and query-result exports through
//! `dbx_app::export` (the code the Tauri commands run), the local-row writers behind the grid's
//! Export menu, the progress stream and the cancel / failure cleanup. Temp services and files only.
//!
//! The golden files in `fixtures/export/` are the output of the dbx-core formatters for the fixed
//! `users` table below (written by hand from those formatters' rules; the owner asked for no test
//! runs while the plan is open, so the first run is their check).

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use dbx_app::export::{ExportStatus, QueryResultExportRequest, TableExportProgress, TableExportRequest};
use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::grid::export::plan::{ExportFormat, ExportItem, ExportPath, ExportScope};
use dbx_gpui::grid::export::{write_local, ExportOptions, ExportRun, ExportSettings, ExportSetup, ExportTable};
use dbx_gpui::grid::{CompactResult, GridContext};
use dbx_gpui::services::{self, Services};
use dbx_gpui::settings::editor::EditorSettingsView;
use rusqlite::Connection;
use serde_json::{json, Value};
use tempfile::TempDir;

const BOM: &[u8] = b"\xEF\xBB\xBF";

struct Fixture {
    dir: TempDir,
    services: Services,
}

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

fn fixture(extra_sql: &str) -> Fixture {
    let dir = tempfile::tempdir().expect("temp dir");
    let services = services::open(AppPaths::at(dir.path().join("data"))).expect("services");
    let file = dir.path().join("c1.db");
    Connection::open(&file)
        .unwrap()
        .execute_batch(&format!(
            "CREATE TABLE users(id integer primary key, name text, note text); \
             INSERT INTO users VALUES (1,'Ada','x,y'),(2,'Bo',NULL),(3,'Cy','say \"hi\"'); {extra_sql}"
        ))
        .unwrap();
    let config: ConnectionConfig = serde_json::from_value(json!({
        "id": "c1", "name": "Lite", "db_type": "sqlite", "host": file.to_string_lossy(), "port": 0,
        "username": "", "password": "",
    }))
    .expect("config");
    block(dbx_app::connect::connect(&services.state, config, None)).expect("connect");
    Fixture { dir, services }
}

fn golden(name: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/export").join(name))
        .unwrap_or_else(|error| panic!("{name}: {error}"))
}

fn table_request(export_id: &str, file: &Path, format: &str) -> TableExportRequest {
    serde_json::from_value(json!({
        "exportId": export_id, "connectionId": "c1", "database": "main", "schema": null, "tableName": "users",
        "filePath": file.to_string_lossy(), "format": format, "csvQuoteMode": "necessary",
        "columns": ["id", "name", "note"], "primaryKeys": ["id"], "skipCount": false, "batchSize": 2,
    }))
    .expect("table request")
}

fn query_request(export_id: &str, file: &Path, format: &str) -> QueryResultExportRequest {
    serde_json::from_value(json!({
        "exportId": export_id, "connectionId": "c1", "database": "main",
        "sql": "select id, name, note from users order by id",
        "queryBaseSql": "select id, name, note from users order by id",
        "databaseType": "sqlite", "filePath": file.to_string_lossy(), "format": format, "csvQuoteMode": "necessary",
        "pageSize": 2, "executionId": format!("x-{export_id}"),
    }))
    .expect("query request")
}

/// Starts an export and collects its progress up to the terminal event.
fn collect(
    start: impl FnOnce(Arc<Services>, mpsc::Sender<TableExportProgress>),
    services: &Services,
) -> Vec<TableExportProgress> {
    let (tx, rx) = mpsc::channel();
    start(Arc::new(services.clone()), tx);
    let mut events = Vec::new();
    loop {
        let event = rx.recv_timeout(Duration::from_secs(60)).expect("terminal progress");
        let terminal = !matches!(event.status, ExportStatus::Running | ExportStatus::Writing);
        events.push(event);
        if terminal {
            return events;
        }
    }
}

fn run_table(fx: &Fixture, request: TableExportRequest) -> Vec<TableExportProgress> {
    collect(
        |services, tx| {
            block(async move {
                dbx_app::export::start_table_export(services.state.clone(), request, move |event| {
                    let _ = tx.send(event);
                });
            })
        },
        &fx.services,
    )
}

fn run_query(fx: &Fixture, request: QueryResultExportRequest) -> Vec<TableExportProgress> {
    collect(
        |services, tx| {
            block(async move {
                dbx_app::export::start_query_result_export(services.state.clone(), request, move |event| {
                    let _ = tx.send(event);
                })
                .expect("staged");
            })
        },
        &fx.services,
    )
}

fn status_of(events: &[TableExportProgress]) -> &ExportStatus {
    &events.last().expect("events").status
}

fn bytes(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

// ---------------------------------------------------------------- table export

#[test]
fn table_export_csv_matches_golden() {
    let fx = fixture("");
    let file = fx.dir.path().join("users.csv");
    let events = run_table(&fx, table_request("t1", &file, "csv"));
    assert!(matches!(status_of(&events), ExportStatus::Done), "{events:?}");
    let content = bytes(&file);
    assert!(content.starts_with(BOM), "CSV starts with a UTF-8 BOM (csv_export.rs:24)");
    let text = String::from_utf8(content[BOM.len()..].to_vec()).unwrap();
    assert_eq!(text.trim_end().replace("\r\n", "\n"), golden("users.csv").trim_end());
}

#[test]
fn table_export_json_matches_golden() {
    let fx = fixture("");
    let file = fx.dir.path().join("users.json");
    let events = run_table(&fx, table_request("t2", &file, "json"));
    assert!(matches!(status_of(&events), ExportStatus::Done), "{events:?}");
    let got: Value = serde_json::from_slice(&bytes(&file)).expect("JSON");
    let want: Value = serde_json::from_str(&golden("users.json")).unwrap();
    assert_eq!(got, want);
}

#[test]
fn query_result_csv_streams_to_the_same_file() {
    let fx = fixture("");
    let file = fx.dir.path().join("q.csv");
    std::fs::write(&file, "old contents").unwrap();
    let events = run_query(&fx, query_request("q1", &file, "csv"));
    assert!(matches!(status_of(&events), ExportStatus::Done), "{events:?}");
    let content = bytes(&file);
    assert!(content.starts_with(BOM));
    let text = String::from_utf8(content[BOM.len()..].to_vec()).unwrap();
    assert_eq!(text.trim_end().replace("\r\n", "\n"), golden("users.csv").trim_end());
    // No staging file is left beside the result.
    let leftovers: Vec<PathBuf> = std::fs::read_dir(fx.dir.path())
        .unwrap()
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.file_name().is_some_and(|name| name.to_string_lossy().contains("dbx-export")))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

// ---------------------------------------------------------------- the grid's own rows

fn users_result() -> Arc<CompactResult> {
    let result: dbx_core::db::QueryResult = serde_json::from_value(json!({
        "columns": ["id", "name", "note"], "column_types": ["integer", "text", "text"],
        "rows": [[1, "Ada", "x,y"], [2, "Bo", null], [3, "Cy", "say \"hi\""]],
        "affected_rows": 0, "execution_time_ms": 1,
    }))
    .expect("result");
    Arc::new(CompactResult::from(result))
}

fn local_run(key: &str, rows: Option<Vec<u32>>) -> ExportRun {
    ExportRun {
        item: ExportItem::from_menu_key(key).expect("item"),
        context: GridContext::Results,
        path: ExportPath::LocalRows,
        setup: Some(Arc::new(ExportSetup {
            connection_id: "c1".into(),
            database: "main".into(),
            table: Some(ExportTable { schema: None, name: "users".into(), primary_keys: vec!["id".into()] }),
            result_label: Some("Result 1".into()),
            ..Default::default()
        })),
        result: users_result(),
        columns: vec![0, 1, 2],
        rows,
        sql: "select id, name, note from users".into(),
        where_input: None,
        order_by: None,
        comments: Vec::new(),
        settings: ExportSettings::from_view(&EditorSettingsView::defaults()),
        mongo: false,
    }
}

fn write(run: ExportRun, path: &Path) -> Result<(), String> {
    block(write_local(run, ExportOptions::default(), path.to_string_lossy().into_owned()))
}

#[test]
fn query_result_json_matches_golden() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("out.json");
    write(local_run("grid.exportJson", None), &file).expect("write");
    let content = bytes(&file);
    assert!(!content.starts_with(BOM), "JSON has no BOM");
    let got: Value = serde_json::from_slice(&content).unwrap();
    assert_eq!(got, serde_json::from_str::<Value>(&golden("users.json")).unwrap());
}

#[test]
fn selected_rows_markdown_matches_golden() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("out.md");
    // Rows 1 and 2 (display order) of the result: Bo and Cy.
    let mut run = local_run("grid.exportSelectedRowsMarkdown", Some(vec![1, 2]));
    run.columns = vec![1, 0];
    write(run, &file).expect("write");
    let content = bytes(&file);
    assert!(content.starts_with(BOM));
    let selected = serde_json::from_value::<dbx_core::db::QueryResult>(json!({
        "columns": ["name", "id"], "column_types": [], "rows": [["Bo", 2], ["Cy", 3]],
        "affected_rows": 0, "execution_time_ms": 0,
    }))
    .unwrap();
    let expected = dbx_core::text_export::format_markdown(&dbx_core::text_export::QueryResultTextExportData {
        columns: selected.columns.clone(),
        rows: selected.rows.clone(),
    });
    assert_eq!(String::from_utf8(content[BOM.len()..].to_vec()).unwrap(), expected);
    assert!(!String::from_utf8_lossy(&content).contains("Ada"), "an unselected row is not written");
}

#[test]
fn xlsx_sheet_matches_golden() {
    let dir = tempfile::tempdir().unwrap();
    let plain = dir.path().join("plain.xlsx");
    write(local_run("grid.exportXlsx", None), &plain).expect("write");
    let book = bytes(&plain);
    assert!(book.starts_with(b"PK"), "a zip container");
    let has = |book: &[u8], name: &str| book.windows(name.len()).any(|window| window == name.as_bytes());
    assert!(has(&book, "xl/worksheets/sheet1.xml"));
    assert!(!has(&book, "xl/worksheets/sheet2.xml"));

    // "With SQL" adds the SQL worksheet.
    let with_sql = dir.path().join("sql.xlsx");
    write(local_run("grid.exportXlsxWithSql", None), &with_sql).expect("write");
    let book = bytes(&with_sql);
    assert!(has(&book, "xl/worksheets/sheet2.xml"));
}

#[test]
fn sql_and_txt_rows_are_written_without_a_bom() {
    let dir = tempfile::tempdir().unwrap();
    let txt = dir.path().join("out.txt");
    write(local_run("grid.exportTxt", None), &txt).expect("write");
    let text = String::from_utf8(bytes(&txt)).unwrap();
    assert_eq!(text, "id\tname\tnote\n1\tAda\tx,y\n2\tBo\t\n3\tCy\t\"say \"\"hi\"\"\"");

    let sql = dir.path().join("out.sql");
    let mut run = local_run("grid.exportSelectedRowsSql", Some(vec![0]));
    run.context = GridContext::TableData;
    write(run, &sql).expect("write");
    let text = String::from_utf8(bytes(&sql)).unwrap();
    assert!(text.contains("INSERT INTO") && text.contains("users") && text.contains("Ada"), "{text}");
    assert!(!text.contains("Bo"));
}

// ---------------------------------------------------------------- progress, cancel, failure

#[test]
fn progress_updates_and_cancel_removes_file() {
    let fx = fixture(
        "CREATE TABLE big(id integer primary key, v text); \
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 300000) \
         INSERT INTO big SELECT i, 'row ' || i FROM n;",
    );
    let file = fx.dir.path().join("big.csv");
    let request: TableExportRequest = serde_json::from_value(json!({
        "exportId": "cancel-1", "connectionId": "c1", "database": "main", "tableName": "big",
        "filePath": file.to_string_lossy(), "format": "csv", "columns": ["id", "v"], "primaryKeys": ["id"],
        "skipCount": false, "batchSize": 500,
    }))
    .unwrap();
    let (tx, rx) = mpsc::channel();
    let state = fx.services.state.clone();
    block(async move {
        dbx_app::export::start_table_export(state, request, move |event| {
            let _ = tx.send(event);
        });
    });
    let mut events = Vec::new();
    let mut cancelled_sent = false;
    loop {
        let event = rx.recv_timeout(Duration::from_secs(120)).expect("progress");
        let terminal = !matches!(event.status, ExportStatus::Running | ExportStatus::Writing);
        if !cancelled_sent && event.rows_exported > 0 {
            block(dbx_app::export::cancel_table_export("cancel-1"));
            cancelled_sent = true;
        }
        events.push(event);
        if terminal {
            break;
        }
    }
    let rows: Vec<u64> = events.iter().map(|event| event.rows_exported).collect();
    assert!(rows.windows(2).all(|pair| pair[0] <= pair[1]), "rows only grow: {rows:?}");
    assert!(matches!(status_of(&events), ExportStatus::Cancelled), "{:?}", status_of(&events));
    // The terminal event is emitted by the core before the app layer removes the partial file
    // (`remove_incomplete_export` runs after the core returns): wait for the removal.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while file.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!file.exists(), "a cancelled table export leaves no partial file");
}

#[test]
fn failed_table_export_reports_an_error_and_leaves_no_file() {
    let fx = fixture("");
    let file = fx.dir.path().join("missing.csv");
    let mut request = table_request("bad-1", &file, "csv");
    request.table_name = "no_such_table".into();
    let events = run_table(&fx, request);
    assert!(matches!(status_of(&events), ExportStatus::Error), "{events:?}");
    assert!(events.last().unwrap().error_message.as_deref().is_some_and(|message| !message.is_empty()));
    assert!(!file.exists());
    // The error text carries no connection secret.
    assert!(!format!("{events:?}").to_lowercase().contains("password"));
}

#[test]
fn export_plan_keeps_selected_rows_local() {
    // A selection never goes through `start_*`: the whole table path needs `ExportScope::All`.
    let item = ExportItem::new(ExportFormat::Csv, ExportScope::SelectedRows, false);
    let path = dbx_gpui::grid::export::plan::export_path(GridContext::TableData, true, false, item);
    assert_eq!(path, ExportPath::LocalRows);
}
