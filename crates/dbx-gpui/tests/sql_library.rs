//! The SQL Library store (P2.7 Task 9) over a real SQLite `Storage` in a temp data dir. Written, not
//! run (owner rule: builds and test runs happen once, after P2.8).

use dbx_core::saved_sql::{SavedSqlFile, SavedSqlFolder};
use dbx_core::storage::Storage;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::saved_sql::rules::OpenTargetMode;
use dbx_gpui::saved_sql::store::{migrate_legacy, DropSide, SaveFileRequest, SavedSqlError, SavedSqlStore};
use dbx_gpui::services;
use gpui_kit::{AppContext as _, Entity, Task, TestAppContext};
use tempfile::TempDir;

struct Rig {
    store: Entity<SavedSqlStore>,
    storage: Storage,
    _dir: TempDir,
}

fn rig(cx: &mut TestAppContext) -> Rig {
    rig_with(cx, None)
}

/// A rig whose connection `c1` is saved with `password` (kept in the memory secret store).
fn rig_with_connection(cx: &mut TestAppContext, password: &str) -> Rig {
    rig_with(cx, Some(password))
}

fn rig_with(cx: &mut TestAppContext, password: Option<&str>) -> Rig {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().expect("temp dir");
    let services = services::open(AppPaths::at(dir.path().join("data"))).expect("services");
    if let Some(password) = password {
        let config: dbx_core::models::connection::ConnectionConfig = serde_json::from_value(serde_json::json!({
            "id": "c1", "name": "Conn c1", "db_type": "sqlite",
            "host": dir.path().join("c1.db").to_string_lossy(), "port": 0,
            "username": "", "password": password,
        }))
        .expect("sqlite config");
        block(services.connections().upsert(config)).expect("save connection");
    }
    let storage = services.storage.clone();
    cx.update(|cx| cx.set_global(services));
    let store = cx.new(|_| SavedSqlStore::default());
    Rig { store, storage, _dir: dir }
}

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

fn run<T: 'static>(cx: &mut TestAppContext, task: Task<T>) -> T {
    cx.foreground_executor().block_test(task)
}

fn request(name: &str, folder: Option<&str>) -> SaveFileRequest {
    SaveFileRequest {
        id: None,
        connection_id: "c1".into(),
        folder_id: folder.map(str::to_string),
        name: name.into(),
        database: "main".into(),
        catalog: None,
        schema: None,
        sql: format!("select '{name}'"),
    }
}

fn save(rig: &Rig, cx: &mut TestAppContext, req: SaveFileRequest) -> Result<SavedSqlFile, SavedSqlError> {
    let task = rig.store.update(cx, |store, cx| store.save_file(req, cx));
    run(cx, task)
}

fn folder(rig: &Rig, cx: &mut TestAppContext, parent: Option<&str>, name: &str) -> SavedSqlFolder {
    let task = rig.store.update(cx, |store, cx| store.create_folder("c1", parent, name, cx));
    run(cx, task).expect("folder")
}

fn stored(rig: &Rig) -> (Vec<SavedSqlFolder>, Vec<SavedSqlFile>) {
    let library = block(rig.storage.load_saved_sql_library_summary()).expect("summary");
    (library.folders, library.files)
}

#[gpui_kit::test]
fn name_conflict_is_case_insensitive_with_sql_suffix(cx: &mut TestAppContext) {
    let rig = rig(cx);
    let first = save(&rig, cx, request("Report.sql", None)).expect("first save");
    assert_eq!(first.order_index, 0);
    // "report" is "report.sql" in the same folder: the same name, whatever the case.
    for clash in ["report", "REPORT.SQL", "Report.sql"] {
        let error = save(&rig, cx, request(clash, None)).expect_err(clash);
        assert!(matches!(error, SavedSqlError::NameConflict { ref name } if name == clash), "{error:?}");
    }
    // Another folder, another connection: no conflict.
    let other = folder(&rig, cx, None, "Other");
    save(&rig, cx, request("report", Some(&other.id))).expect("same name in another folder");
    let mut elsewhere = request("report", None);
    elsewhere.connection_id = "c2".into();
    save(&rig, cx, elsewhere).expect("same name for another connection");
    // Saving the file itself again (same id) is not a conflict.
    let mut again = request("report.sql", None);
    again.id = Some(first.id.clone());
    again.sql = "select 2".into();
    let updated = save(&rig, cx, again).expect("overwrite in place");
    assert_eq!((updated.id.as_str(), updated.order_index), (first.id.as_str(), 0));
    // `saveFile` stores the name as given (the save dialog adds `.sql`, `savedSqlStore.ts:319-359`);
    // the clash check above is what ignores the suffix and the case.
    let mut names: Vec<String> = stored(&rig).1.into_iter().map(|f| f.name).collect();
    names.sort();
    // The first file was saved again as `report.sql` (same id).
    assert_eq!(names, ["report", "report", "report.sql"]);
}

#[gpui_kit::test]
fn delete_folder_removes_subtree_only(cx: &mut TestAppContext) {
    let rig = rig(cx);
    let a = folder(&rig, cx, None, "a");
    let b = folder(&rig, cx, Some(&a.id), "b");
    let c = folder(&rig, cx, None, "c");
    for (name, parent) in [("in_a", &a.id), ("in_b", &b.id), ("in_c", &c.id)] {
        save(&rig, cx, request(name, Some(parent))).expect(name);
    }
    save(&rig, cx, request("root", None)).expect("root file");
    let task = rig.store.update(cx, |store, cx| store.delete_folder(&a.id, cx));
    run(cx, task).expect("delete");
    let (folders, files) = stored(&rig);
    assert_eq!(folders.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["c"]);
    let mut names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
    names.sort();
    // `saveFile` stores the name as given: no `.sql` is added.
    assert_eq!(names, ["in_c", "root"]);
    // The in-memory library agrees.
    let memory = cx.read_entity(&rig.store, |store, _| store.library().files.len());
    assert_eq!(memory, 2);
}

#[gpui_kit::test]
fn move_respects_depth_guard(cx: &mut TestAppContext) {
    let rig = rig(cx);
    let a = folder(&rig, cx, None, "a");
    let b = folder(&rig, cx, Some(&a.id), "b");
    let c = folder(&rig, cx, Some(&b.id), "c");
    // A folder never moves into its own subtree.
    for into in [&b.id, &c.id, &a.id] {
        let task = rig.store.update(cx, |store, cx| store.move_folder(&a.id, Some(into), cx));
        run(cx, task).expect("refused moves succeed as no-ops");
    }
    let (folders, _) = stored(&rig);
    assert_eq!(folders.iter().find(|f| f.id == a.id).unwrap().parent_folder_id, None);
    // Moving a leaf to the root works.
    let task = rig.store.update(cx, |store, cx| store.move_folder(&c.id, None, cx));
    run(cx, task).expect("move");
    let (folders, _) = stored(&rig);
    assert_eq!(folders.iter().find(|f| f.id == c.id).unwrap().parent_folder_id, None);
    assert_eq!(cx.read_entity(&rig.store, |store, _| store.library().folders.len()), 3);
}

#[gpui_kit::test]
fn reorder_persists_order_index(cx: &mut TestAppContext) {
    let rig = rig(cx);
    let one = save(&rig, cx, request("one", None)).unwrap();
    let two = save(&rig, cx, request("two", None)).unwrap();
    let three = save(&rig, cx, request("three", None)).unwrap();
    let task = rig.store.update(cx, |store, cx| store.reorder_files(&three.id, &one.id, DropSide::Before, cx));
    run(cx, task).expect("reorder");
    let (_, files) = stored(&rig);
    let order = |id: &str| files.iter().find(|f| f.id == id).unwrap().order_index;
    assert_eq!((order(&three.id), order(&one.id), order(&two.id)), (0, 1, 2));
    // Moving into a folder appends to it and closes the gap behind.
    let target = folder(&rig, cx, None, "target");
    let task =
        rig.store.update(cx, |store, cx| store.move_files(&[one.id.clone(), two.id.clone()], Some(&target.id), cx));
    run(cx, task).expect("move");
    let (_, files) = stored(&rig);
    let find = |id: &str| files.iter().find(|f| f.id == id).unwrap();
    assert_eq!((find(&one.id).folder_id.as_deref(), find(&one.id).order_index), (Some(target.id.as_str()), 0));
    assert_eq!((find(&two.id).folder_id.as_deref(), find(&two.id).order_index), (Some(target.id.as_str()), 1));
    assert_eq!((find(&three.id).folder_id.as_deref(), find(&three.id).order_index), (None, 0));
}

#[gpui_kit::test]
fn lazy_content_load(cx: &mut TestAppContext) {
    let rig = rig(cx);
    let saved = save(&rig, cx, request("lazy", None)).unwrap();
    // A fresh store (a new launch) loads the summary without SQL text.
    let fresh = cx.new(|_| SavedSqlStore::default());
    let task = fresh.update(cx, |store, cx| store.load(cx));
    run(cx, task).expect("load");
    let file = cx.read_entity(&fresh, |store, _| store.file(&saved.id).cloned()).expect("summary row");
    assert!(!file.sql_loaded && file.sql.is_empty());
    let task = fresh.update(cx, |store, cx| store.ensure_content(&saved.id, cx));
    let loaded = run(cx, task).expect("content");
    assert!(loaded.sql_loaded);
    assert_eq!(loaded.sql, "select 'lazy'");
    let again = cx.read_entity(&fresh, |store, _| store.file(&saved.id).cloned()).unwrap();
    assert!(again.sql_loaded && again.sql == "select 'lazy'");
    // An unknown id is not found.
    let task = fresh.update(cx, |store, cx| store.ensure_content("missing", cx));
    assert_eq!(run(cx, task).err(), Some(SavedSqlError::NotFound));
}

#[gpui_kit::test]
fn record_usage_increments(cx: &mut TestAppContext) {
    let rig = rig(cx);
    let saved = save(&rig, cx, request("used", None)).unwrap();
    assert_eq!(saved.open_count, 0);
    for expected in 1..=2 {
        let task = rig.store.update(cx, |store, cx| store.record_usage(&saved.id, cx));
        let file = run(cx, task).expect("file");
        assert_eq!(file.open_count, expected);
        assert!(file.opened_at.is_some());
    }
    let (_, files) = stored(&rig);
    assert_eq!(files[0].open_count, 2);
    // The SQL text on disk is untouched by a metadata update of an unloaded row.
    let fresh = cx.new(|_| SavedSqlStore::default());
    let task = fresh.update(cx, |store, cx| store.load(cx));
    run(cx, task).expect("load");
    let task = fresh.update(cx, |store, cx| store.record_usage(&saved.id, cx));
    run(cx, task).expect("usage");
    let task = fresh.update(cx, |store, cx| store.ensure_content(&saved.id, cx));
    assert_eq!(run(cx, task).expect("content").sql, "select 'used'");
}

#[gpui_kit::test]
fn legacy_local_storage_library_migrates_once(cx: &mut TestAppContext) {
    let rig = rig(cx);
    let raw = r#"{"folders":[{"id":"f1","connectionId":"c1","name":"Old","createdAt":"t","updatedAt":"t"}],
        "files":[{"id":"s1","connectionId":"c1","folderId":"f1","name":"old.sql","database":"main","sql":"select 1","createdAt":"t","updatedAt":"t"}]}"#;
    let written = block(migrate_legacy(&rig.storage, raw)).expect("migrate");
    assert_eq!(written, 2);
    let (folders, files) = stored(&rig);
    assert_eq!((folders.len(), files.len()), (1, 1));
    // A second run never writes over a library that has rows.
    let again = r#"{"folders":[],"files":[{"id":"s2","connectionId":"c1","name":"new.sql","database":"main","sql":"x","createdAt":"t","updatedAt":"t"}]}"#;
    assert_eq!(block(migrate_legacy(&rig.storage, again)).expect("second"), 0);
    assert_eq!(stored(&rig).1.len(), 1);
    // Unparseable text is an empty library.
    assert_eq!(block(migrate_legacy(&rig.storage, "not json")).expect("junk"), 0);
}

#[gpui_kit::test]
fn copy_files_to_database_names_copies_and_keeps_schema(cx: &mut TestAppContext) {
    let rig = rig(cx);
    let mut source = request("report.sql", None);
    source.schema = Some("public".into());
    let saved = save(&rig, cx, source).unwrap();
    let same_db = dbx_gpui::saved_sql::rules::SavedSqlTarget {
        connection_id: "c1".into(),
        database: "main".into(),
        schema: Some("other".into()),
        catalog: None,
    };
    let task = rig
        .store
        .update(cx, |store, cx| store.copy_files_to_database(&[saved.id.clone(), saved.id.clone()], &same_db, cx));
    let copies = run(cx, task).expect("copy");
    assert_eq!(copies.len(), 1, "the same id twice copies once");
    assert_eq!(copies[0].name, "report_copy1.sql");
    assert_eq!(copies[0].schema.as_deref(), Some("public"), "the same database keeps the source schema");
    let other_db = dbx_gpui::saved_sql::rules::SavedSqlTarget { database: "shop".into(), ..same_db };
    let task = rig.store.update(cx, |store, cx| store.copy_files_to_database(&[saved.id.clone()], &other_db, cx));
    let copies = run(cx, task).expect("copy again");
    assert_eq!(copies[0].name, "report_copy2.sql");
    assert_eq!((copies[0].database.as_str(), copies[0].schema.as_deref()), ("shop", Some("other")));
    let _ = OpenTargetMode::Saved;
}

#[gpui_kit::test]
fn library_rows_hold_no_secrets(cx: &mut TestAppContext) {
    // The connection `c1` really holds the password (through the repository, so it lives in the secret
    // store); files are saved, renamed and copied against it, and the database file is scanned.
    let password = "S3cr3t-lib-p27";
    let rig = rig_with_connection(cx, password);
    let services = cx.update(|cx| cx.global::<services::Services>().clone());
    let loaded = block(services.connections().get("c1")).expect("load").expect("c1 is saved");
    assert_eq!(loaded.password, password, "the planted password is live on the connection");

    let saved = save(&rig, cx, request("clean", None)).unwrap();
    let task = rig.store.update(cx, |store, cx| store.rename_file(&saved.id, "renamed", cx));
    run(cx, task).expect("rename");
    let target = dbx_gpui::saved_sql::rules::SavedSqlTarget {
        connection_id: "c1".into(),
        database: "shop".into(),
        schema: None,
        catalog: None,
    };
    let task = rig.store.update(cx, |store, cx| store.copy_files_to_database(&[saved.id.clone()], &target, cx));
    run(cx, task).expect("copy");
    let (folders, files) = stored(&rig);
    assert_eq!(files.len(), 2, "the rename and the copy are stored, so the scan has rows to look at");

    let db = AppPaths::at(rig._dir.path().join("data")).db_path;
    let conn = rusqlite::Connection::open(db).expect("open the database");
    let mut seen = 0;
    for table in ["saved_sql_files", "saved_sql_folders", "app_state", "history"] {
        let mut statement = conn.prepare(&format!("SELECT * FROM {table}")).expect(table);
        let columns = statement.column_count();
        let mut rows = statement.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            for index in 0..columns {
                seen += 1;
                if let Ok(text) = row.get::<_, String>(index) {
                    assert!(!text.contains(password), "{table} column {index} holds the password");
                }
            }
        }
    }
    assert!(seen > 0);
    assert!(!format!("{folders:?}{files:?}").contains(password));
}
