//! The MongoDB sidebar tree against a real server (P5.5 Task 2). `#[ignore]`: reads `DBX_GPUI_TEST_MONGO_URL`
//! (`mongodb://127.0.0.1:27017`, a throwaway container; pattern of `tests/sidebar_servers.rs`) and skips when it
//! is unset. The test creates `dbx_p55_tree` (a collection, a view, a time-series collection and a GridFS
//! bucket that must stay hidden), walks the tree and drops the database again, also when an assertion fails.

use std::sync::{Arc, Mutex};

use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::document::sidebar::{collection_kind_of, CollectionKind};
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services::{self, Services};
use dbx_gpui::sidebar::loader::{self, Children, LoadContext};
use dbx_gpui::sidebar::node::{NodeType, TreeNode};
use serde_json::json;
use tempfile::TempDir;

const ID: &str = "c1";
const DB: &str = "dbx_p55_tree";

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

fn fixture() -> (TempDir, Services) {
    let dir = tempfile::tempdir().expect("temp data dir");
    let store: Arc<Mutex<dyn SecretStore>> = Arc::new(Mutex::new(MemorySecretStore::default()));
    let services = services::open_with_secrets(AppPaths::at(dir.path().join("data")), store).expect("services");
    (dir, services)
}

fn load(services: &Services, ctx: &LoadContext, node: &TreeNode) -> Vec<TreeNode> {
    match block(loader::load_children(services, ctx, node)).unwrap_or_else(|error| panic!("load {}: {error}", node.id))
    {
        Children::Nodes(nodes) => nodes,
        Children::None => panic!("{} loads nothing", node.id),
    }
}

fn run(services: &Services, command: &str) {
    block(dbx_app::documents::run_command(&services.state, ID, DB, command, None))
        .unwrap_or_else(|error| panic!("{command}: {error}"));
}

#[test]
#[ignore]
fn live_tree_lists_databases_and_collections() {
    let Ok(url) = std::env::var("DBX_GPUI_TEST_MONGO_URL") else {
        eprintln!("skipped: DBX_GPUI_TEST_MONGO_URL is not set");
        return;
    };
    let rest = url.trim_start_matches("mongodb://").trim_end_matches('/');
    let (host, port) = rest.rsplit_once(':').unwrap_or((rest, "27017"));
    let config: ConnectionConfig = serde_json::from_value(json!({
        "id": ID, "name": "Mongo", "db_type": "mongodb", "host": host, "port": port.parse::<u16>().expect("port"),
        "username": "", "password": "", "save_password": false,
    }))
    .expect("config");
    let (_dir, services) = fixture();
    block(services.connections().upsert(config.clone())).expect("save connection");
    block(async { services.state.configs.write().await.insert(ID.to_string(), config.clone()) });
    let ctx = LoadContext {
        config: config.clone(),
        page_size: 500,
        show_system_schemas: false,
        search_filter: None,
        table_name_filters: Default::default(),
        simple_display: false,
    };

    struct Cleanup<'a>(&'a Services);
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            let _ = block(dbx_app::documents::drop_database(&self.0.state, ID, DB));
        }
    }
    let _cleanup = Cleanup(&services);

    run(&services, r#"{"create":"plain"}"#);
    run(&services, r#"{"create":"people_view","viewOn":"plain","pipeline":[]}"#);
    run(&services, r#"{"create":"metrics","timeseries":{"timeField":"ts"}}"#);
    run(&services, r#"{"create":"fs.files"}"#);
    run(&services, r#"{"create":"fs.chunks"}"#);

    let mut connection = TreeNode::new(ID, "Mongo", NodeType::Connection);
    connection.connection_id = Some(ID.into());
    let databases = load(&services, &ctx, &connection);
    assert!(databases.iter().any(|row| row.id == format!("{ID}:{DB}")), "the new database is listed");
    assert!(databases.iter().all(|row| !matches!(row.label.as_str(), "admin" | "config" | "local")));

    let database = databases.iter().find(|row| row.label == DB).expect("database row").clone();
    let collections = load(&services, &ctx, &database);
    let kind_of =
        |name: &str| {
            collections.iter().find(|row| row.label == name).map(collection_kind_of).unwrap_or_else(|| {
                panic!("no row {name}: {:?}", collections.iter().map(|r| &r.label).collect::<Vec<_>>())
            })
        };
    assert_eq!(kind_of("plain"), CollectionKind::Collection);
    assert_eq!(kind_of("people_view"), CollectionKind::View);
    assert_eq!(kind_of("metrics"), CollectionKind::TimeSeries);
    assert!(collections.iter().all(|row| row.node_type.as_str() == "mongo-collection"));
    assert!(collections.iter().all(|row| row.children.is_none()), "collection rows are leaves (R10)");
    // The GridFS bucket and its backing collections stay hidden when the backend reports the bucket.
    assert!(collections.iter().all(|row| row.label != "fs"), "no GridFS row");
}

// ------------------------------------------------------------------- paging and counts (P5.5 Task 7)

use dbx_app::documents::FindRequest;
use dbx_gpui::document::load::{load_page, CoreDocumentBackend, DocumentBackend};

const PAGING_DB: &str = "dbx_p55_paging";

/// The tests share `PAGING_DB` and each drops it when done, so they must not overlap.
static PAGING_LOCK: Mutex<()> = Mutex::new(());

/// A connection to `DBX_GPUI_TEST_MONGO_URL`, or `None` (skip). The guard serialises the tests on `PAGING_DB`.
fn live_connection() -> Option<(TempDir, Services, std::sync::MutexGuard<'static, ()>)> {
    let url = std::env::var("DBX_GPUI_TEST_MONGO_URL").ok().or_else(|| {
        eprintln!("skipped: DBX_GPUI_TEST_MONGO_URL is not set");
        None
    })?;
    let rest = url.trim_start_matches("mongodb://").trim_end_matches('/');
    let (host, port) = rest.rsplit_once(':').unwrap_or((rest, "27017"));
    let config: ConnectionConfig = serde_json::from_value(json!({
        "id": ID, "name": "Mongo", "db_type": "mongodb", "host": host, "port": port.parse::<u16>().expect("port"),
        "username": "", "password": "", "save_password": false,
    }))
    .expect("config");
    let lock = PAGING_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let (dir, services) = fixture();
    block(services.connections().upsert(config.clone())).expect("save connection");
    block(async { services.state.configs.write().await.insert(ID.to_string(), config) });
    Some((dir, services, lock))
}

struct DropPagingDb<'a>(&'a Services);

impl Drop for DropPagingDb<'_> {
    fn drop(&mut self) {
        let _ = block(dbx_app::documents::drop_database(&self.0.state, ID, PAGING_DB));
    }
}

fn fill(services: &Services, collection: &str, count: usize) {
    for start in (0..count).step_by(10_000) {
        let docs: Vec<_> =
            (start..count.min(start + 10_000)).map(|i| json!({ "_id": i, "n": i, "even": i % 2 == 0 })).collect();
        block(dbx_app::documents::insert_documents(
            &services.state,
            ID,
            PAGING_DB,
            collection,
            &json!(docs).to_string(),
        ))
        .expect("insert");
    }
}

fn request(collection: &str, skip: u64, filter: Option<&str>, execution_id: &str) -> FindRequest {
    FindRequest {
        connection_id: ID.into(),
        database: PAGING_DB.into(),
        collection: collection.into(),
        skip,
        limit: 100,
        filter: filter.map(str::to_owned),
        projection: None,
        sort: Some(r#"{"n":1}"#.into()),
        collation: None,
        cursor: None,
        cursor_pagination: false,
        execution_id: Some(execution_id.into()),
    }
}

/// 1,205 documents, pages 0..12: the estimate without a filter, the exact count with one.
#[test]
#[ignore]
fn live_find_pages_and_totals() {
    let Some((_dir, services, _lock)) = live_connection() else { return };
    let _cleanup = DropPagingDb(&services);
    fill(&services, "docs", 1_205);
    let backend: Arc<dyn DocumentBackend> = Arc::new(CoreDocumentBackend::new(services.state.clone()));
    for page in 0..=12u64 {
        let id = format!("find-{page}");
        let loaded =
            block(load_page(backend.clone(), request("docs", page * 100, None, &id), Vec::new())).expect("page");
        assert_eq!(loaded.documents.len(), if page < 12 { 100 } else { 5 }, "page {page}");
        assert_eq!(loaded.total, 1_205);
        assert!(!loaded.total_is_exact, "no filter: the estimate");
        assert_eq!(loaded.rows.rows.len(), loaded.documents.len());
    }
    let filtered = block(load_page(backend, request("docs", 0, Some(r#"{"even":true}"#), "find-f"), Vec::new()))
        .expect("filtered");
    assert_eq!((filtered.total, filtered.total_is_exact), (603, true), "a filter counts exactly");
}

/// 300,000 documents: the exact count under its own execution id, then a cancel while it may still run.
#[test]
#[ignore]
fn live_exact_count_then_cancel_on_reload() {
    let Some((_dir, services, _lock)) = live_connection() else { return };
    let _cleanup = DropPagingDb(&services);
    fill(&services, "big", 300_000);
    let backend: Arc<dyn DocumentBackend> = Arc::new(CoreDocumentBackend::new(services.state.clone()));
    let exact = block(backend.count(ID.into(), PAGING_DB.into(), "big".into(), None, "count-1".into())).expect("count");
    assert_eq!(exact, 300_000);
    let running = services::runtime().expect("runtime").spawn(backend.count(
        ID.into(),
        PAGING_DB.into(),
        "big".into(),
        Some(r#"{"even":{"$in":[true,false]}}"#.into()),
        "count-2".into(),
    ));
    let cancelled = block(backend.cancel("count-2".into()));
    let outcome = block(running).expect("join");
    // Either the cancel landed (the canceled error) or the count had finished already.
    match outcome {
        Ok(total) => assert_eq!(total, 300_000),
        Err(error) => assert!(cancelled && error == dbx_core::query::canceled_error(), "{error}"),
    }
}

// ------------------------------------------------------------------- grid save and Export all (P5.5 Task 8)

use dbx_gpui::document::export::MongoFullExport;
use dbx_gpui::document::grid_rows::to_compact_result;
use dbx_gpui::document::save::{plan_write_ops, CoreDocumentWriter, DocumentWriter, WriteOp};
use dbx_gpui::grid::edit::custom_save::{DocumentGridChanges, NewRowMeta};
use dbx_gpui::grid::export::plan::{ExportItem, ExportPath};
use dbx_gpui::grid::export::{
    fetch_full_result, write_full_result, ExportOptions, ExportRun, ExportSettings, FullResultEvents, FullResultSource,
};
use dbx_gpui::grid::GridContext;
use dbx_gpui::settings::editor::EditorSettingsView;
use std::collections::{BTreeMap, BTreeSet};

const OID: &str = "64b0f0f0f0f0f0f0f0f0f0f0";

/// The fetch and the write halves back to back (the grid asks for the path between them).
async fn run_full_result(
    run: ExportRun,
    options: ExportOptions,
    file_path: String,
    source: Arc<dyn FullResultSource>,
    export_id: String,
    table_name: String,
    tx: futures::channel::mpsc::UnboundedSender<dbx_app::export::TableExportProgress>,
) {
    let events = FullResultEvents::new(export_id, table_name, tx);
    if let Some((run, written)) = fetch_full_result(run, source, events.clone()).await {
        write_full_result(run, written, options, file_path, events).await;
    }
}

fn find_all(services: &Services, collection: &str) -> Vec<serde_json::Value> {
    let backend = CoreDocumentBackend::new(services.state.clone());
    let mut request = request(collection, 0, None, "find-all");
    request.limit = 1000;
    request.sort = Some(r#"{"_id":1}"#.into());
    let found = block(backend.find(request)).expect("find");
    found.extended_documents.unwrap_or(found.documents)
}

/// An update, an insert from a clone and a delete, read back: the int64, the ObjectId and the date keep their BSON
/// types because the update sends only the changed cells and the clone copies the extended original.
#[test]
#[ignore]
fn live_save_roundtrip_int64_objectid_date() {
    let Some((_dir, services, _lock)) = live_connection() else { return };
    let _cleanup = DropPagingDb(&services);
    let seed = json!([
        { "_id": { "$oid": OID }, "name": "a", "n": { "$numberLong": "9007199254740993" }, "d": { "$date": "2024-01-01T00:00:00Z" } },
        { "_id": "string-id", "name": "b" },
        { "_id": 3, "name": "c" },
    ]);
    block(dbx_app::documents::insert_documents(&services.state, ID, PAGING_DB, "items", &seed.to_string()))
        .expect("seed");

    let backend: Arc<dyn DocumentBackend> = Arc::new(CoreDocumentBackend::new(services.state.clone()));
    let mut load = request("items", 0, None, "save-load");
    load.sort = Some(r#"{"_id":1}"#.into());
    let page = block(load_page(backend, load, Vec::new())).expect("page");
    let columns = page.rows.columns.clone();
    let rows = Arc::new(to_compact_result(page.rows.clone(), 0));
    let row_of = |id: &serde_json::Value| page.documents.iter().position(|doc| &doc["_id"] == id).expect("row") as u32;
    let (oid_row, string_row) = (row_of(&json!({ "$oid": OID })), row_of(&json!("string-id")));
    let column = |name: &str| columns.iter().position(|column| column == name).expect("column") as u16;

    let mut changes = DocumentGridChanges {
        dirty_rows: BTreeMap::new(),
        new_rows: Vec::new(),
        new_row_meta: Vec::new(),
        deleted_rows: BTreeSet::from([string_row]),
        columns: columns.clone(),
        rows: rows.clone(),
    };
    changes
        .dirty_rows
        .insert(oid_row, BTreeMap::from([(column("name"), json!("a2")), (column("n"), json!("9007199254740995"))]));
    // The clone: the grid's cells of the source row, the name edited.
    let mut clone: Vec<serde_json::Value> =
        (0..columns.len()).map(|col| rows.rows.value(oid_row as usize, col).unwrap()).collect();
    clone[column("name") as usize] = json!("clone");
    changes.new_rows.push(clone);
    changes
        .new_row_meta
        .push(NewRowMeta { source_index: Some(oid_row), edited_columns: BTreeSet::from([column("name")]) });

    let copies = page.copy_documents.as_ref().map(|docs| docs.as_slice());
    let ops = plan_write_ops(&changes, &page.documents, copies).expect("plan");
    assert_eq!(ops.len(), 3);
    assert!(matches!(ops[2], WriteOp::Insert { preserve_bson_types: true, .. }));
    let writer = CoreDocumentWriter::new(services.state.clone(), ID.into(), PAGING_DB.into(), "items".into());
    for op in ops {
        block(writer.write(op)).expect("write");
    }

    let after = find_all(&services, "items");
    assert!(after.iter().all(|doc| doc["_id"] != json!("string-id")), "the delete went through the string id");
    let original = after.iter().find(|doc| doc["_id"] == json!({ "$oid": OID })).expect("updated document");
    assert_eq!(original["name"], "a2");
    assert!(original["n"].get("$numberLong").is_some(), "the int64 stays an int64: {original}");
    assert_eq!(original["n"]["$numberLong"], "9007199254740995");
    assert!(original["d"].get("$date").is_some(), "the date stays a date: {original}");
    let cloned = after.iter().find(|doc| doc["name"] == "clone").expect("cloned document");
    assert!(cloned["_id"].get("$oid").is_some() && cloned["_id"] != json!({ "$oid": OID }), "a new ObjectId: {cloned}");
    assert!(cloned["n"].get("$numberLong").is_some() && cloned["d"].get("$date").is_some(), "{cloned}");
}

/// The backend gate is the last line: every write on a read-only connection is rejected, and nothing changes.
#[test]
#[ignore]
fn live_save_on_a_read_only_connection_is_blocked() {
    let Some((_dir, services, _lock)) = live_connection() else { return };
    let _cleanup = DropPagingDb(&services);
    block(dbx_app::documents::insert_documents(&services.state, ID, PAGING_DB, "items", r#"[{"_id":1,"name":"a"}]"#))
        .expect("seed");
    let mut read_only = block(async { services.state.configs.read().await.get(ID).cloned() }).expect("config");
    read_only.id = "ro".into();
    read_only.read_only = true;
    block(async { services.state.configs.write().await.insert("ro".into(), read_only) });
    let writer = CoreDocumentWriter::new(services.state.clone(), "ro".into(), PAGING_DB.into(), "items".into());
    for op in [
        WriteOp::Update { id: "1".into(), doc_json: r#"{"$set":{"name":"x"}}"#.into() },
        WriteOp::Delete { id: "1".into() },
        WriteOp::Insert { doc_json: r#"{"name":"y"}"#.into(), preserve_bson_types: false },
    ] {
        let error = block(writer.write(op)).expect_err("a read-only connection rejects the write");
        assert!(error.to_lowercase().contains("read-only") || error.to_lowercase().contains("read only"), "{error}");
    }
    let after = find_all(&services, "items");
    assert_eq!(after.len(), 1);
    assert_eq!(after[0]["name"], "a");
}

/// 30,000 seeded documents exported as CSV and JSON: both files hold every document.
#[test]
#[ignore]
fn live_export_all_seeded_30k_documents() {
    let Some((_dir, services, _lock)) = live_connection() else { return };
    let _cleanup = DropPagingDb(&services);
    fill(&services, "export", 30_000);
    let backend: Arc<dyn DocumentBackend> = Arc::new(CoreDocumentBackend::new(services.state.clone()));
    let inputs: dbx_gpui::document::export::SharedExportInputs = Default::default();
    let out = tempfile::tempdir().expect("temp dir");
    for (key, name) in [("grid.exportCsv", "all.csv"), ("grid.exportJson", "all.json")] {
        let source = Arc::new(MongoFullExport::new(
            backend.clone(),
            ID.into(),
            PAGING_DB.into(),
            "export".into(),
            inputs.clone(),
        ));
        let run = ExportRun {
            item: ExportItem::from_menu_key(key).expect("item"),
            context: GridContext::Results,
            path: ExportPath::FullResult,
            setup: None,
            result: Arc::new(dbx_gpui::document::export::documents_to_export_result(&[], 0)),
            columns: Vec::new(),
            rows: None,
            sql: String::new(),
            where_input: None,
            order_by: None,
            comments: Vec::new(),
            settings: ExportSettings::from_view(&EditorSettingsView::defaults()),
            mongo: true,
        };
        let path = out.path().join(name);
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        block(run_full_result(
            run,
            ExportOptions::default(),
            path.to_string_lossy().into_owned(),
            source,
            "live".into(),
            "export".into(),
            tx,
        ));
        let mut last = None;
        while let Ok(event) = rx.try_recv() {
            last = Some(event);
        }
        let last = last.expect("events");
        assert!(matches!(last.status, dbx_app::export::ExportStatus::Done), "{:?}", last.error_message);
        assert_eq!(last.rows_exported, 30_000);
        let text = std::fs::read_to_string(&path).expect("file");
        if name.ends_with(".csv") {
            assert_eq!(text.trim_start_matches('\u{feff}').lines().count(), 30_001, "a header and every document");
        } else {
            let docs: serde_json::Value = serde_json::from_str(&text).expect("json");
            assert_eq!(docs.as_array().map(Vec::len), Some(30_000));
        }
    }
}
