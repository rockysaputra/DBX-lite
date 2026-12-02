//! P3.4 Task 1: the structure tab over a real workspace. The metadata backend and the apply ports are
//! fakes (`StructureTestBackend`); the data and query tabs run on a temp SQLite file. Temp data dirs
//! only; never the owner's data or the Keychain.
//!
//! Vue: `queryStore.ts` (`openTableStructure`, `isTabDirty`, `discardTabChanges`, `shouldConfirmTabClose`,
//! `invalidateTableStructure`), `App.vue` (`handleSaveTab`, `saveTabForCloseAll`), `useNavigationTargets.ts`
//! (`onStructureEditorSaved`), `TableStructureEditor.vue` (mount, `applyChanges`, `refreshVersion`).

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use dbx_core::schema::TablePartitionStatus;
use dbx_core::types::{ColumnInfo, ConstraintInfo, ForeignKeyInfo, IndexInfo, QueryResult, TableInfo, TriggerInfo};
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::query::executor::QueryTarget;
use dbx_gpui::query::guarded::Guarded;
use dbx_gpui::query::guards::{Clock, SystemClock};
use dbx_gpui::services::{self, Services};
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::settings::SettingsStore;
use dbx_gpui::shortcuts::actions::FocusSearch;
use dbx_gpui::sidebar::node::{NodeType, TreeNode};
use dbx_gpui::structure::apply::{ApplyExec, StructureApplyPorts};
use dbx_gpui::structure::capabilities::TableInfoTab;
use dbx_gpui::structure::draft::{create_column_drafts, ColumnDraft, StructureDraftState};
use dbx_gpui::structure::metadata::{MetadataFacet, StructureMetadataBackend, StructureTarget};
use dbx_gpui::structure::persist::{create_current_draft, write_structure_draft, DdlEdit};
use dbx_gpui::structure_editor::surface::StructureTestBackend;
use dbx_gpui::structure_editor::tab::{StructureTabRequest, STRUCTURE_DRAFT_KEY};
use dbx_gpui::structure_editor::StructureEditor;
use dbx_gpui::table_data::meta::{FetchResult, TableMetaCache, TableMetaRequest};
use dbx_gpui::table_data::open_policy::OpenMode;
use dbx_gpui::table_data::surface::TableDataSurface;
use dbx_gpui::workspace::app_close::AppCloseHook;
use dbx_gpui::workspace::app_menu::CloseAction;
use dbx_gpui::workspace::shortcuts::SaveSql;
use dbx_gpui::workspace::structure_tabs::ObjectListRefresh;
use dbx_gpui::workspace::Workspace;
use futures::future::LocalBoxFuture;
use gpui_kit::{px, size, AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext};
use rusqlite::Connection;
use serde_json::{json, Value};

// ---------------------------------------------------------------------------------------------
// Fakes
// ---------------------------------------------------------------------------------------------

fn column(name: &str, data_type: &str, primary: bool) -> ColumnInfo {
    serde_json::from_value(json!({
        "name": name, "data_type": data_type, "is_nullable": !primary, "column_default": null,
        "is_primary_key": primary, "extra": null, "comment": null, "numeric_precision": null,
        "numeric_scale": null, "character_maximum_length": null,
    }))
    .expect("column")
}

fn fake_columns() -> Vec<ColumnInfo> {
    vec![column("id", "INTEGER", true), column("name", "TEXT", false)]
}

/// Answers at once: two columns, the comment "people", no secondary rows. Counts the columns calls
/// per table name.
#[derive(Default)]
struct FakeBackend {
    column_calls: RefCell<HashMap<String, usize>>,
}

impl FakeBackend {
    fn calls(&self, table: &str) -> usize {
        self.column_calls.borrow().get(table).copied().unwrap_or(0)
    }
}

fn ok<T: 'static>(value: T) -> LocalBoxFuture<'static, Result<T, String>> {
    Box::pin(async move { Ok(value) })
}

impl StructureMetadataBackend for FakeBackend {
    fn ensure_connected(&self, _: &str) -> LocalBoxFuture<'static, Result<(), String>> {
        ok(())
    }
    fn columns(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ColumnInfo>, String>> {
        *self.column_calls.borrow_mut().entry(t.table_name.clone()).or_insert(0) += 1;
        ok(fake_columns())
    }
    fn indexes(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<IndexInfo>, String>> {
        ok(Vec::new())
    }
    fn foreign_keys(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ForeignKeyInfo>, String>> {
        ok(Vec::new())
    }
    fn constraints(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ConstraintInfo>, String>> {
        ok(Vec::new())
    }
    fn triggers(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TriggerInfo>, String>> {
        ok(Vec::new())
    }
    fn table_comment(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        ok(Some("people".to_string()))
    }
    fn list_tables(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TableInfo>, String>> {
        ok(Vec::new())
    }
    fn table_owner(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        ok(None)
    }
    fn partition_status(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<TablePartitionStatus, String>> {
        Box::pin(async { Err("no probe".to_string()) })
    }
    fn mysql_auto_increment(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        ok(None)
    }
    fn data_types(&self, _: &str, _: &str) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        ok(Vec::new())
    }
    fn query(
        &self,
        _: &str,
        _: &str,
        _: String,
        _: Option<usize>,
    ) -> LocalBoxFuture<'static, Result<QueryResult, String>> {
        Box::pin(async { Err("no query".to_string()) })
    }
}

/// The apply ports: the guard proceeds, the batch succeeds unless `fail` is set; every batch is counted.
#[derive(Default)]
struct PortsState {
    fail: Cell<bool>,
    /// The guard refuses (a production confirm answered No): nothing runs.
    refuse: Cell<bool>,
    executed: Cell<usize>,
}

struct FakePorts(Rc<PortsState>);

impl StructureApplyPorts for FakePorts {
    fn run_guarded(
        &mut self,
        _: &StructureTarget,
        _: String,
        execute: LocalBoxFuture<'static, Result<ApplyExec, String>>,
    ) -> LocalBoxFuture<'static, Guarded<ApplyExec>> {
        if self.0.refuse.get() {
            return Box::pin(async { Guarded::Cancelled });
        }
        Box::pin(async move {
            match execute.await {
                Ok(exec) => Guarded::Done(exec),
                Err(error) => Guarded::Failed(error),
            }
        })
    }
    fn list_invalid_indexes(&mut self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        ok(Vec::new())
    }
    fn execute_batch(
        &mut self,
        _: &StructureTarget,
        _: Vec<String>,
        _: u64,
    ) -> LocalBoxFuture<'static, Result<Option<i64>, String>> {
        self.0.executed.set(self.0.executed.get() + 1);
        let fail = self.0.fail.get();
        Box::pin(async move {
            if fail {
                Err("table is locked".to_string())
            } else {
                Ok(Some(0))
            }
        })
    }
    fn apply_sqlite(
        &mut self,
        t: &StructureTarget,
        _: dbx_core::table_structure_sql::TableStructureSqlOptions,
        _: String,
    ) -> LocalBoxFuture<'static, Result<Option<i64>, String>> {
        self.execute_batch(t, Vec::new(), 0)
    }
    fn record_history(&mut self, _: dbx_core::history::HistoryEntry) -> LocalBoxFuture<'static, ()> {
        Box::pin(async {})
    }
    fn invalidate_caches(&mut self, _: &StructureTarget) {}
    fn clock(&self) -> Rc<dyn Clock> {
        Rc::new(SystemClock)
    }
    fn translate(&self, key: &str, _: &[(&str, &str)]) -> String {
        key.to_string()
    }
}

// ---------------------------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------------------------

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

fn config(value: Value) -> ConnectionConfig {
    serde_json::from_value(value).expect("config")
}

fn wait_until(cx: &mut VisualTestContext, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
    for _ in 0..800 {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out");
}

struct Harness {
    workspace: Entity<Workspace>,
    cx: VisualTestContext,
    backend: Rc<FakeBackend>,
    ports: Rc<PortsState>,
}

/// A workspace over the temp data dir `dir`: `c1` is SQLite on `dir/c1.db` (tables `users` and
/// `orders`), `m1` a MySQL connection only the fakes answer for.
fn open_workspace(
    cx: &mut TestAppContext,
    dir: &Path,
    editor: Vec<(&'static str, Value)>,
    payload: Option<Value>,
) -> Harness {
    cx.executor().allow_parking();
    let file = dir.join("c1.db");
    Connection::open(&file)
        .unwrap()
        .execute_batch(
            "CREATE TABLE users(id integer primary key, name text); CREATE TABLE orders(id integer primary key);",
        )
        .unwrap();
    let services = services::open(AppPaths::at(dir.join("data"))).expect("services");
    let sqlite = config(json!({
        "id": "c1", "name": "Conn c1", "db_type": "sqlite", "host": file.to_string_lossy(), "port": 0,
        "username": "", "password": "",
    }));
    let mysql = config(json!({
        "id": "m1", "name": "Conn m1", "db_type": "mysql", "host": "127.0.0.1", "port": 1,
        "username": "u", "password": "",
    }));
    block(services.connections().upsert(sqlite)).expect("save c1");
    block(services.connections().upsert(mysql)).expect("save m1");
    if let Some(payload) = &payload {
        block(services.storage.save_open_tabs_state(payload)).expect("seed the open-tabs row");
    }
    let rt = services::runtime().unwrap();
    let settings = SettingsStore::open(services.storage.clone(), rt).expect("settings");
    let mut editor_settings = EditorSettingsView::load(&services.storage, rt);
    for (key, value) in editor {
        editor_settings.set_raw(key, value);
    }
    let backend = Rc::new(FakeBackend::default());
    let ports = Rc::new(PortsState::default());
    let (test_backend, test_ports) = (backend.clone(), ports.clone());
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        dbx_gpui::editor::init(cx);
        cx.set_global(services);
        cx.set_global(settings);
        cx.set_global(editor_settings);
        cx.set_global(I18n::new(Locale::En));
        cx.set_global(TableMetaCache::new());
        cx.set_global(StructureTestBackend {
            backend: test_backend,
            ports: Rc::new(move || Box::new(FakePorts(test_ports.clone())) as Box<dyn StructureApplyPorts>),
        });
        dbx_gpui::workspace::shortcuts::init(cx);
    });
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        let workspace = cx.new(|cx| Workspace::new(window, cx));
        *out.borrow_mut() = Some(workspace.clone());
        gpui_kit::component::Root::new(workspace, window, cx)
    });
    let workspace = slot.borrow_mut().take().expect("workspace");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1280.), px(800.)));
    let ready = workspace.clone();
    wait_until(&mut cx, |cx| {
        cx.update(|_, cx| ready.read(cx).connections_loaded() && ready.read(cx).open_tabs_ready())
    });
    Harness { workspace, cx, backend, ports }
}

fn request(connection_id: &str, database: &str, table: &str) -> StructureTabRequest {
    StructureTabRequest {
        connection_id: connection_id.into(),
        database: database.into(),
        schema: None,
        catalog: None,
        table_name: table.into(),
        initial_tab: None,
        initial_target: None,
    }
}

fn new_column(name: &str) -> ColumnDraft {
    serde_json::from_value(json!({
        "id": format!("new:{name}"), "name": name, "dataType": "INTEGER", "isNullable": true, "isPrimaryKey": false,
    }))
    .expect("column draft")
}

impl Harness {
    fn open(&mut self, request: StructureTabRequest) -> String {
        let workspace = self.workspace.clone();
        let id = self
            .cx
            .update(|window, cx| {
                workspace.update(cx, |workspace, cx| workspace.open_table_structure(request, window, cx))
            })
            .expect("a structure tab");
        self.cx.run_until_parked();
        id
    }

    fn open_users(&mut self) -> String {
        self.open(request("c1", "main", "users"))
    }

    fn editor(&mut self, id: &str) -> Entity<StructureEditor> {
        self.cx.update(|_, cx| self.workspace.read(cx).structure_editor(id)).expect("a structure editor")
    }

    fn update_draft(&mut self, id: &str, f: impl FnOnce(&mut StructureDraftState)) {
        let editor = self.editor(id);
        self.cx.update(|window, cx| editor.update(cx, |editor, cx| editor.update_draft(f, window, cx)));
        self.cx.run_until_parked();
    }

    /// Adds a new column, then waits for the preview so Apply can run. The preview is debounced on
    /// the executor's clock (300 ms, `TSE:1632-1662`), which only a test advances.
    fn make_dirty(&mut self, id: &str, name: &str) {
        let column = new_column(name);
        self.update_draft(id, move |draft| draft.columns.push(column));
        self.cx.executor().advance_clock(Duration::from_millis(300));
        let editor = self.editor(id);
        wait_until(&mut self.cx, |cx| cx.update(|_, cx| editor.read(cx).can_apply()));
    }

    fn stored_draft(&mut self, id: &str) -> Option<Value> {
        self.cx.update(|_, cx| {
            self.workspace
                .read(cx)
                .tab_store()
                .read(cx)
                .tab(id)
                .and_then(|tab| tab.extra.get(STRUCTURE_DRAFT_KEY).cloned())
        })
    }

    fn is_dirty(&mut self, id: &str) -> bool {
        self.cx.update(|_, cx| self.workspace.read(cx).tab_store().read(cx).is_dirty(id))
    }

    fn has_tab(&mut self, id: &str) -> bool {
        self.cx.update(|_, cx| self.workspace.read(cx).tab_store().read(cx).tab(id).is_some())
    }

    fn tab_count(&mut self) -> usize {
        self.cx.update(|_, cx| self.workspace.read(cx).tab_store().read(cx).tabs().len())
    }

    fn close(&mut self, ids: Vec<String>) {
        let workspace = self.workspace.clone();
        self.cx
            .update(|window, cx| workspace.update(cx, |workspace, cx| workspace.request_close_tabs(ids, window, cx)));
        self.cx.run_until_parked();
    }

    fn dialog_open(&mut self) -> bool {
        self.cx.update(|_, cx| self.workspace.read(cx).close_confirm().is_some())
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.cx.run_until_parked();
    }

    fn tree_refreshes(&mut self) -> Vec<ObjectListRefresh> {
        self.cx.update(|_, cx| self.workspace.read(cx).structure_tree_refreshes().to_vec())
    }

    /// Plain Mod+S, as the user presses it: the R4 interceptor routes it to the structure editor in
    /// front (`TSE:3859-3863`).
    fn save_active(&mut self) {
        self.cx.simulate_keystrokes("cmd-s");
        self.cx.run_until_parked();
    }

    fn flush(&mut self) -> Value {
        let workspace = self.workspace.clone();
        let task = self.cx.update(|_, cx| workspace.update(cx, |workspace, cx| workspace.flush_open_tabs(cx)));
        self.cx.foreground_executor().block_test(task).expect("flush");
        let storage = self.cx.update(|_, cx| cx.global::<Services>().storage.clone());
        block(storage.load_open_tabs_state()).expect("load the row").expect("a row")
    }

    /// A data tab of `table` on `c1`, loaded.
    fn open_data(&mut self, table: &str) -> Entity<TableDataSurface> {
        let mut node = TreeNode::new(format!("c1:main:__tables:{table}"), table, NodeType::Table);
        node.connection_id = Some("c1".into());
        node.database = Some("main".into());
        let workspace = self.workspace.clone();
        self.cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.open_table_data(node, OpenMode::NewTab, window, cx))
        });
        let surface =
            self.cx.update(|_, cx| workspace.read(cx).active_data_surface(cx)).expect("the data tab is in front");
        let loaded = surface.clone();
        wait_until(&mut self.cx, |cx| cx.update(|_, cx| loaded.read(cx).grid().is_some()));
        surface
    }
}

/// A complete draft as `createCurrentDraft` writes it for `users` on SQLite: clean, Columns active,
/// columns and comment loaded.
fn clean_users_draft() -> Value {
    let state = StructureDraftState {
        columns: create_column_drafts(&fake_columns(), Some(DatabaseType::Sqlite)),
        ..StructureDraftState::default()
    };
    let facets = [MetadataFacet::Columns, MetadataFacet::Comment];
    let draft = create_current_draft(
        &state,
        false,
        &DdlEdit::default(),
        TableInfoTab::Columns,
        &facets,
        &BTreeMap::new(),
        None,
        true,
    );
    write_structure_draft(&draft)
}

// ---------------------------------------------------------------------------------------------
// Open, restore, draft
// ---------------------------------------------------------------------------------------------

/// `QS:3159-3166`: a second open of the same table focuses the tab and bumps its request id.
#[gpui_kit::test]
fn open_twice_focuses_existing_tab(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), Vec::new(), None);
    let mut first = request("c1", "main", "users");
    first.initial_tab = Some(TableInfoTab::Columns);
    let id = h.open(first);
    let other = h.open(request("c1", "main", "orders"));
    assert_ne!(id, other);
    let mut again = request("c1", "main", "users");
    again.schema = Some(String::new());
    again.initial_tab = Some(TableInfoTab::Indexes);
    assert_eq!(h.open(again), id, "schema \"\" matches None");
    assert_eq!(h.tab_count(), 2);
    assert_eq!(h.cx.update(|_, cx| h.workspace.read(cx).active_tab_id(cx)), Some(id.clone()));
    let editor = h.editor(&id);
    let (request_id, tab) = h.cx.update(|_, cx| (editor.read(cx).initial().request_id, editor.read(cx).active_tab()));
    assert_eq!(request_id, Some(2));
    assert_eq!(tab, TableInfoTab::Indexes, "the bumped initial tab applies");
    let title = h.cx.update(|_, cx| h.workspace.read(cx).tab_store().read(cx).tab(&id).map(|tab| tab.title.clone()));
    assert_eq!(title.as_deref(), Some("Edit: users"));
}

/// A Tauri payload's structure tab is no longer parked: it is drawn once in front (R6 starts it then,
/// and only it), and its `structureDraft` is written back byte for byte.
#[gpui_kit::test]
fn structure_tab_restores_from_tauri_payload(cx: &mut TestAppContext) {
    let draft = clean_users_draft();
    let tab = |id: &str, table: &str, draft: Option<&Value>| {
        let mut tab = json!({
            "id": id, "title": format!("Edit: {table}"), "connectionId": "c1", "database": "main", "sql": "",
            "mode": "structure", "structureTableName": table,
        });
        if let Some(draft) = draft {
            tab["structureDraft"] = draft.clone();
        }
        tab
    };
    let payload = json!({ "tabs": [tab("s", "users", Some(&draft)), tab("s2", "orders", None)], "activeTabId": "s" });
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), Vec::new(), Some(payload));
    assert_eq!(h.tab_count(), 2);
    let (editor, idle) = (h.editor("s"), h.editor("s2"));
    h.cx.run_until_parked();
    assert!(h.cx.update(|_, cx| editor.read(cx).is_started()), "the tab in front starts");
    assert!(!h.cx.update(|_, cx| idle.read(cx).is_started()), "a tab never in front does not (R6)");
    assert_eq!(h.backend.calls("orders"), 0);
    assert!(h.cx.debug_bounds("structure-editor").is_some(), "the editor is drawn");
    assert!(!h.is_dirty("s"));

    let row = h.flush();
    let written = row["tabs"].as_array().unwrap().iter().find(|tab| tab["id"] == json!("s")).expect("tab s").clone();
    assert_eq!(
        serde_json::to_string(&written[STRUCTURE_DRAFT_KEY]).unwrap(),
        serde_json::to_string(&draft).unwrap(),
        "the draft is written back unchanged"
    );
    assert_eq!(written["structureTableName"], json!("users"));
}

/// `update:draft` (`CA:2600`): an edit writes `structureDraft` with `dirty: true` and the tab is dirty.
#[gpui_kit::test]
fn draft_change_writes_structure_draft_extra(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), Vec::new(), None);
    let id = h.open_users();
    assert_eq!(h.backend.calls("users"), 1, "the new tab loaded its columns");
    let clean = h.stored_draft(&id).expect("the hydrated draft is synced");
    assert_eq!(clean["dirty"], json!(false));
    assert!(!h.is_dirty(&id));
    h.make_dirty(&id, "age");
    let draft = h.stored_draft(&id).expect("a draft");
    assert_eq!(draft["dirty"], json!(true));
    assert_eq!(draft["columns"].as_array().map(Vec::len), Some(3));
    assert!(h.is_dirty(&id));
}

// ---------------------------------------------------------------------------------------------
// Review Focus 2: close and save flows
// ---------------------------------------------------------------------------------------------

/// `QS:3511`: a dirty structure tab is always asked about, whatever `confirmUnsavedSqlClose` says.
#[gpui_kit::test]
fn dirty_structure_tab_prompts_with_setting_off(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), vec![("confirmUnsavedSqlClose", json!(false))], None);
    let id = h.open_users();
    h.make_dirty(&id, "age");
    h.close(vec![id.clone()]);
    assert!(h.dialog_open());
    assert!(h.has_tab(&id));
}

/// `APP:1856-1864`: Save in the prompt applies, then the tab closes.
#[gpui_kit::test]
fn save_from_close_prompt_applies_then_closes(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), Vec::new(), None);
    let id = h.open_users();
    h.make_dirty(&id, "age");
    h.close(vec![id.clone()]);
    h.click("close-confirm-save");
    let workspace = h.workspace.clone();
    let closing = id.clone();
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tab(&closing).is_none()));
    assert_eq!(h.ports.executed.get(), 1, "the change ran once");
    assert!(!h.dialog_open());
}

/// `APP:1863`: a failed apply keeps the tab, shows the error and asks again.
#[gpui_kit::test]
fn failed_apply_resumes_the_prompt(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), Vec::new(), None);
    h.ports.fail.set(true);
    let id = h.open_users();
    h.make_dirty(&id, "age");
    h.close(vec![id.clone()]);
    h.click("close-confirm-save");
    let workspace = h.workspace.clone();
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| workspace.read(cx).close_confirm().is_some()));
    assert_eq!(h.ports.executed.get(), 1);
    assert!(h.has_tab(&id));
    assert!(h.is_dirty(&id));
    let editor = h.editor(&id);
    let error = h.cx.update(|_, cx| editor.read(cx).state().error_message.clone());
    assert_eq!(error, "table is locked");
}

/// `APP:1802-1805`: Save All stops at the first structure tab whose apply fails and asks again.
#[gpui_kit::test]
fn save_all_stops_at_failed_structure_tab(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), Vec::new(), None);
    h.ports.fail.set(true);
    let users = h.open_users();
    h.make_dirty(&users, "age");
    let orders = h.open(request("c1", "main", "orders"));
    h.make_dirty(&orders, "total");
    h.close(vec![users.clone(), orders.clone()]);
    h.click("close-confirm-save-all");
    let workspace = h.workspace.clone();
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| workspace.read(cx).close_confirm().is_some()));
    assert_eq!(h.ports.executed.get(), 1, "the second tab is not applied after the first failed");
    assert_eq!(h.tab_count(), 2);
}

/// `QS:3344-3346`: discarding a structure tab (the app-close prompt) drops `structureDraft`; the tab stays.
#[gpui_kit::test]
fn discard_drops_structure_draft(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), Vec::new(), None);
    let id = h.open_users();
    h.make_dirty(&id, "age");
    let closed = Rc::new(Cell::new(None));
    let seen = closed.clone();
    h.cx.update(|_, cx| {
        cx.set_global(AppCloseHook(Rc::new(move |action: CloseAction, _: &mut gpui_kit::App| seen.set(Some(action)))))
    });
    let workspace = h.workspace.clone();
    h.cx.update(|window, cx| {
        workspace.update(cx, |workspace, cx| workspace.request_app_close(CloseAction::Quit, window, cx))
    });
    h.cx.run_until_parked();
    assert!(h.dialog_open(), "keep-drafts still asks about a structure tab");
    h.click("close-confirm-discard");
    wait_until(&mut h.cx, |_| closed.get().is_some());
    assert!(h.has_tab(&id), "the app-close discard keeps the tab");
    assert_eq!(h.stored_draft(&id), None);
    assert!(!h.is_dirty(&id));
}

impl Harness {
    /// Installs an `AppCloseHook` and asks to quit; the returned cell is set once the app would close.
    fn request_quit(&mut self) -> Rc<Cell<Option<CloseAction>>> {
        let closed = Rc::new(Cell::new(None));
        let seen = closed.clone();
        self.cx.update(|_, cx| {
            cx.set_global(AppCloseHook(Rc::new(move |action: CloseAction, _: &mut gpui_kit::App| {
                seen.set(Some(action))
            })))
        });
        let workspace = self.workspace.clone();
        self.cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.request_app_close(CloseAction::Quit, window, cx))
        });
        self.cx.run_until_parked();
        closed
    }

    fn activate(&mut self, id: &str) {
        let workspace = self.workspace.clone();
        let id = id.to_string();
        self.cx.update(|window, cx| workspace.update(cx, |workspace, cx| workspace.activate_tab(&id, window, cx)));
        self.cx.run_until_parked();
    }
}

/// A2 #1 (`QS:3343-3346`, `TSE:3942-3949`): a Discard in the quit prompt is not undone by the tab
/// switch that brings the next tab's prompt (Vue has no sync before a tab switch, and the kept-alive
/// editor emits again only on a real change), so Discard on each structure tab finishes the quit.
#[gpui_kit::test]
fn app_close_discard_each_structure_tab_finishes_quit(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), Vec::new(), None);
    let users = h.open_users();
    h.make_dirty(&users, "age");
    let orders = h.open(request("c1", "main", "orders"));
    h.make_dirty(&orders, "total");
    let closed = h.request_quit();
    assert!(h.dialog_open());
    h.click("close-confirm-discard");
    assert!(h.dialog_open(), "the second structure tab is asked about");
    h.click("close-confirm-discard");
    wait_until(&mut h.cx, |_| closed.get().is_some());
    assert_eq!(closed.get(), Some(CloseAction::Quit));
    for id in [&users, &orders] {
        assert_eq!(h.stored_draft(id), None, "{id} keeps no draft");
        assert!(!h.is_dirty(id));
    }
}

/// A2 #1, second case: Discard on one tab and Cancel on the next; switching between the tabs
/// afterwards does not bring the discarded edits back into the record.
#[gpui_kit::test]
fn app_close_discard_survives_later_tab_switches(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), Vec::new(), None);
    let users = h.open_users();
    h.make_dirty(&users, "age");
    let orders = h.open(request("c1", "main", "orders"));
    h.make_dirty(&orders, "total");
    let closed = h.request_quit();
    let first = h.cx.update(|_, cx| h.workspace.read(cx).active_tab_id(cx)).expect("a tab in front");
    let second = if first == users { orders.clone() } else { users.clone() };
    h.click("close-confirm-discard");
    h.click("close-confirm-cancel");
    assert!(closed.get().is_none(), "Cancel keeps the app open");
    assert!(!h.is_dirty(&first));
    h.activate(&first);
    h.activate(&second);
    h.activate(&first);
    assert!(!h.is_dirty(&first), "the discarded draft stays discarded across tab switches");
    assert_eq!(h.stored_draft(&first).map(|draft| draft["dirty"].clone()), None);
    assert!(h.is_dirty(&second), "the tab that was not discarded keeps its edits");

    // A real change after the discard is sent again, as Vue's watcher would.
    h.make_dirty(&first, "late");
    assert!(h.is_dirty(&first));
}

/// Review Focus 2 (`TSE:3759-3763`, `:3773-3780`): create mode closes only after a successful save. A
/// failed batch keeps the tab and its draft with the error shown; a refused guard keeps them with no
/// error. Nothing reloads the tree.
#[gpui_kit::test]
fn create_mode_failed_save_keeps_tab_and_draft(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), Vec::new(), None);
    let id = h.open(request("c1", "main", ""));
    h.update_draft(&id, |draft| draft.new_table_name = "audit_log".into());
    h.make_dirty(&id, "id");
    let editor = h.editor(&id);

    h.ports.fail.set(true);
    h.save_active();
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| !editor.read(cx).state().saving));
    assert_eq!(h.ports.executed.get(), 1);
    assert!(h.has_tab(&id), "a failed create keeps the tab");
    assert!(h.is_dirty(&id));
    assert!(h.tree_refreshes().is_empty());
    assert_eq!(h.cx.update(|_, cx| editor.read(cx).state().error_message.clone()), "table is locked");

    h.ports.fail.set(false);
    h.ports.refuse.set(true);
    h.save_active();
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| !editor.read(cx).state().saving));
    assert_eq!(h.ports.executed.get(), 1, "a refused guard runs nothing");
    assert!(h.has_tab(&id), "a refused create keeps the tab");
    assert!(h.is_dirty(&id));
    assert!(h.tree_refreshes().is_empty());
    assert!(h.cx.update(|_, cx| editor.read(cx).state().error_message.is_empty()), "a refusal shows no error");
}

// ---------------------------------------------------------------------------------------------
// R4: fixed keys
// ---------------------------------------------------------------------------------------------

/// Mod+S on a structure tab applies (`TSE:3859`).
#[gpui_kit::test]
fn mod_s_on_structure_tab_applies(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), Vec::new(), None);
    let id = h.open_users();
    h.make_dirty(&id, "age");
    h.save_active();
    let ports = h.ports.clone();
    wait_until(&mut h.cx, |_| ports.executed.get() == 1);
    let workspace = h.workspace.clone();
    let tab = id.clone();
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| !workspace.read(cx).tab_store().read(cx).is_dirty(&tab)));
    assert!(h.has_tab(&id), "an edit-mode save keeps the tab");
}

/// Mod+F on a structure tab asks the editor's search first (`CA:961`).
#[gpui_kit::test]
fn mod_f_focuses_structure_search(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), Vec::new(), None);
    let id = h.open_users();
    h.cx.dispatch_action(FocusSearch);
    h.cx.run_until_parked();
    let editor = h.editor(&id);
    assert_eq!(h.cx.update(|_, cx| editor.read(cx).search_focus_request()), Some(TableInfoTab::Columns));
}

/// A1 #3: the preset gear (`emit('openSettings', 'data', 'tableColumnTemplates')`, `TSE:4373`) opens
/// the Data settings scrolled to the Column Templates section (`scrollToInitialSettingsSection`,
/// `EditorSettingsDialog.vue:3646-3652`), which sits at the bottom of the page.
#[gpui_kit::test]
fn configure_gear_opens_data_settings_at_column_templates(cx: &mut TestAppContext) {
    use dbx_gpui::workspace::settings_page::{SettingsCategory, SettingsPage};

    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), Vec::new(), None);
    let id = h.open(request("c1", "main", ""));
    let editor = h.editor(&id);
    h.cx.update(|_, cx| editor.update(cx, |editor, cx| editor.open_column_template_settings(cx)));
    h.cx.run_until_parked();
    let workspace = h.workspace.clone();
    let page = move |cx: &mut VisualTestContext| -> Option<Entity<SettingsPage>> {
        cx.update(|_, cx| {
            let group = workspace.read(cx).editor_workspace().read(cx).focused_group(cx)?;
            let page = group.read(cx).settings_page().cloned();
            page
        })
    };
    wait_until(&mut h.cx, |cx| {
        page(cx).is_some_and(|page| cx.update(|_, cx| page.read(cx).revealed_section().is_some()))
    });
    let page = page(&mut h.cx).expect("the settings page");
    let (category, revealed, top) = h.cx.update(|_, cx| {
        let page = page.read(cx);
        (page.active_category(), page.revealed_section(), page.content_scroll_top())
    });
    assert_eq!(category, SettingsCategory::Data);
    assert_eq!(revealed, Some("tableColumnTemplates"));
    assert!(top > 0., "the content scrolled down to the section, at {top}");
}

/// A2 #5: the interceptor takes plain Mod+S while an `Input` of the editor has the focus (the R4
/// concern: a binding of the focused input must not get it first).
#[gpui_kit::test]
fn mod_s_keystroke_applies_with_input_focused(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), Vec::new(), None);
    // MySQL: the table comment is an enabled `Input` (SQLite has no comment).
    let id = h.open(request("m1", "app", "users"));
    h.make_dirty(&id, "age");
    let editor = h.editor(&id);
    h.cx.update(|window, cx| {
        window.activate_window();
        let input = editor.read(cx).comment_input().clone();
        input.update(cx, |input, cx| input.focus(window, cx));
    });
    h.cx.simulate_keystrokes("cmd-s");
    h.cx.run_until_parked();
    let ports = h.ports.clone();
    wait_until(&mut h.cx, |_| ports.executed.get() == 1);
    // Mod+F with the input focused asks the structure search too (`TSE:3851-3857`).
    h.cx.simulate_keystrokes("cmd-f");
    h.cx.run_until_parked();
    assert_eq!(h.cx.update(|_, cx| editor.read(cx).search_focus_request()), Some(TableInfoTab::Columns));
}

/// A2 #5 (`TSE:3859-3863`, `APP:3203`): plain Mod+S is hard-coded in the structure editor, so it still
/// applies after `saveSql` is rebound; the rebound key (and the `SaveSql` action) only serve query
/// tabs and apply nothing here.
#[gpui_kit::test]
fn mod_s_applies_after_save_sql_rebind(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let shortcuts = vec![("shortcuts", json!({ "saveSql": "Ctrl+Alt+S" }))];
    let mut h = open_workspace(cx, dir.path(), shortcuts, None);
    let id = h.open_users();
    h.make_dirty(&id, "age");
    h.cx.simulate_keystrokes("ctrl-alt-s");
    h.cx.dispatch_action(SaveSql);
    h.cx.run_until_parked();
    assert_eq!(h.ports.executed.get(), 0, "the rebound saveSql does not apply a structure change");
    h.save_active();
    let ports = h.ports.clone();
    wait_until(&mut h.cx, |_| ports.executed.get() == 1);
}

// ---------------------------------------------------------------------------------------------
// After a save (NT:369-433, QS:1241-1256)
// ---------------------------------------------------------------------------------------------

fn schema_loads(h: &mut Harness, surface: &Entity<dbx_gpui::query::QuerySurface>) -> u64 {
    h.cx.update(|_, cx| {
        let editor = surface.read(cx).editor().clone();
        editor.update(cx, |editor, _| editor.begin_schema_load())
    })
}

fn query_tab(h: &mut Harness, database: &str) -> Entity<dbx_gpui::query::QuerySurface> {
    let target = QueryTarget { connection_id: "c1".into(), database: database.into(), schema: None, catalog: None };
    let workspace = h.workspace.clone();
    let surface = h.cx.update(|window, cx| {
        workspace.update(cx, |workspace, cx| workspace.open_query_tab(target, None, None, window, cx))
    });
    h.cx.run_until_parked();
    surface
}

/// `NT:370-375`: a create-mode save closes the tab and reloads the tree row once; nothing else reloads.
#[gpui_kit::test]
fn create_mode_save_closes_tab_and_refreshes_tree(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), Vec::new(), None);
    let query = query_tab(&mut h, "main");
    let id = h.open(request("c1", "main", ""));
    let title = h.cx.update(|_, cx| h.workspace.read(cx).tab_store().read(cx).tab(&id).map(|tab| tab.title.clone()));
    assert_eq!(title.as_deref(), Some("Create Table"));
    h.update_draft(&id, |draft| draft.new_table_name = "audit_log".into());
    h.make_dirty(&id, "id");
    let before = schema_loads(&mut h, &query);
    h.save_active();
    let workspace = h.workspace.clone();
    let closing = id.clone();
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tab(&closing).is_none()));
    assert_eq!(h.ports.executed.get(), 1);
    assert_eq!(
        h.tree_refreshes(),
        [ObjectListRefresh { connection_id: "c1".into(), database: "main".into(), schema: None }]
    );
    assert_eq!(schema_loads(&mut h, &query), before + 1, "no completion reload in create mode");
}

/// `NT:376-380`: a comment change reloads the tree row.
#[gpui_kit::test]
fn comment_change_refreshes_tree(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), Vec::new(), None);
    let id = h.open(request("m1", "app", "users"));
    let editor = h.editor(&id);
    let comment = h.cx.update(|_, cx| editor.read(cx).state().draft.table_comment.clone());
    assert_eq!(comment, "people");
    h.update_draft(&id, |draft| draft.table_comment = "everyone".into());
    h.cx.executor().advance_clock(Duration::from_millis(300));
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| editor.read(cx).can_apply()));
    h.save_active();
    let ports = h.ports.clone();
    wait_until(&mut h.cx, |_| ports.executed.get() == 1);
    h.cx.run_until_parked();
    assert_eq!(
        h.tree_refreshes(),
        [ObjectListRefresh { connection_id: "m1".into(), database: "app".into(), schema: None }]
    );
    assert!(h.has_tab(&id));
}

/// `NT:389-427`: the data tab of the saved table reloads its metadata once (forced) without a page
/// reload; a data tab of another table does nothing.
#[gpui_kit::test]
fn post_save_reloads_matching_data_tab_metadata_only(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), Vec::new(), None);
    let users = h.open_data("users");
    let orders = h.open_data("orders");
    // As the sidebar opens it: a SQLite table row carries the schema `main`
    // (`connectionObjectTreeNodeSchema`), as the data tabs' targets do, and `NT:389` compares it.
    let id = h.open(StructureTabRequest { schema: Some("main".into()), ..request("c1", "main", "users") });
    h.make_dirty(&id, "age");
    h.save_active();
    let watched = users.clone();
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| watched.read(cx).forced_metadata_reloads() == 1));
    h.cx.run_until_parked();
    assert_eq!(h.cx.update(|_, cx| users.read(cx).forced_metadata_reloads()), 1);
    assert_eq!(h.cx.update(|_, cx| orders.read(cx).forced_metadata_reloads()), 0);
    let active = h.cx.update(|_, cx| h.workspace.read(cx).active_tab_id(cx));
    assert_eq!(active, Some(id), "the structure tab stays in front");
}

/// `QS:1248-1251`: the query tabs of the saved table's connection and database reload their
/// completion schema; one on another database does not.
#[gpui_kit::test]
fn post_save_reloads_completion_schema_of_same_database(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), Vec::new(), None);
    let same = query_tab(&mut h, "main");
    let other = query_tab(&mut h, "temp");
    let id = h.open_users();
    h.make_dirty(&id, "age");
    let (same_before, other_before) = (schema_loads(&mut h, &same), schema_loads(&mut h, &other));
    h.save_active();
    let ports = h.ports.clone();
    wait_until(&mut h.cx, |_| ports.executed.get() == 1);
    h.cx.run_until_parked();
    assert_eq!(schema_loads(&mut h, &same), same_before + 2, "one reload, then this probe");
    assert_eq!(schema_loads(&mut h, &other), other_before + 1, "only this probe");
}

/// R11 (`NT:385`): the table's cached metadata goes in every schema; other tables keep theirs.
#[gpui_kit::test]
fn post_save_invalidates_table_meta_by_name(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), Vec::new(), None);
    let meta = |table: &str, schema: &str| TableMetaRequest {
        connection_id: "c1".into(),
        database: "main".into(),
        schema: schema.into(),
        table_name: table.into(),
        table_type: Some("TABLE".into()),
        db_type: Some(DatabaseType::Sqlite),
        driver_profile: None,
        catalog: None,
    };
    let cache = h.cx.update(|_, cx| cx.global::<TableMetaCache>().clone());
    let now = Instant::now();
    let fetch = || async {
        let result: FetchResult = Ok((fake_columns(), Vec::new()));
        result
    };
    for req in [meta("users", ""), meta("users", "audit"), meta("orders", "")] {
        futures::executor::block_on(cache.load_with(req, now, fetch)).expect("seeded");
    }
    let id = h.open_users();
    h.make_dirty(&id, "age");
    h.save_active();
    let ports = h.ports.clone();
    wait_until(&mut h.cx, |_| ports.executed.get() == 1);
    h.cx.run_until_parked();
    assert!(cache.cached(&meta("users", ""), now).is_none());
    assert!(cache.cached(&meta("users", "audit"), now).is_none(), "every schema of the table");
    assert!(cache.cached(&meta("orders", ""), now).is_some());
}

/// R7 (`QS:1241`, `TSE:4135`): another editor of the same table reloads after a save; the saving one
/// only runs its own post-save refresh.
#[gpui_kit::test]
fn other_editor_of_same_table_reloads_on_save(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), Vec::new(), None);
    // `Users` is another tab (the dedupe compares the name as written) but the same refresh key.
    let other = h.open(request("c1", "main", "Users"));
    let id = h.open_users();
    h.make_dirty(&id, "age");
    let (saving_before, other_before) = (h.backend.calls("users"), h.backend.calls("Users"));
    h.save_active();
    let ports = h.ports.clone();
    wait_until(&mut h.cx, |_| ports.executed.get() == 1);
    let backend = h.backend.clone();
    wait_until(&mut h.cx, |_| backend.calls("Users") > other_before);
    h.cx.run_until_parked();
    // The saving editor's post-save refresh is served from its facet cache and revalidated once.
    assert_eq!(h.backend.calls("users"), saving_before + 1, "the saving editor does not also reload (R7)");
    assert!(h.has_tab(&other));
}
