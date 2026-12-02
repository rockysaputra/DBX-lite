//! P3.4 Task 9: the entry points of the structure editor over a real workspace: the sidebar's Edit
//! Structure, Edit Column / Index and Create Table (R8), the data header's Edit Structure and View DDL
//! buttons (E7, R3) and the `editTableStructure` grid shortcut. The metadata backend and the apply ports
//! are fakes (`StructureTestBackend`); the data tabs run on a temp SQLite file. Temp data dirs only.
//!
//! Vue: `useSidebarTreeToolRuntime.ts:152-170` (`openStructureEditor`), `SidebarTreeRuntimeHost.vue:4473`
//! (`createTable`), `ContentArea.vue:925-940, :2053-2058` (the buttons), `DataGrid.vue:8797-8802, :10260,
//! :10747-10750` (the shortcut), `App.vue:2527-2539`.
//!
//! Covered by unit tests instead (they need no window): `compact_tier_keeps_tooltip` and
//! `data_header_buttons_move_to_overflow_at_tier_2` (`table_data/header.rs`), `editor_menu_edit_structure_
//! refuses_views` (`workspace/object_actions/structure.rs`), `grid_shortcut_ignored_in_query_results`
//! (`edit_table_structure_shortcut_is_table_data_only`, `grid/toolbar_tests.rs`).

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use dbx_core::schema::TablePartitionStatus;
use dbx_core::types::{ColumnInfo, ConstraintInfo, ForeignKeyInfo, IndexInfo, QueryResult, TableInfo, TriggerInfo};
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::objects::sidebar::ObjectAction;
use dbx_gpui::query::guarded::Guarded;
use dbx_gpui::query::guards::{Clock, SystemClock};
use dbx_gpui::services;
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::settings::SettingsStore;
use dbx_gpui::sidebar::node::{NodeType, TreeNode};
use dbx_gpui::sidebar::view::SidebarEvent;
use dbx_gpui::structure::apply::{ApplyExec, StructureApplyPorts};
use dbx_gpui::structure::capabilities::TableInfoTab;
use dbx_gpui::structure::metadata::{StructureMetadataBackend, StructureTarget};
use dbx_gpui::structure_editor::ddl_hook::{ViewDdlHook, ViewDdlRequest};
use dbx_gpui::structure_editor::surface::StructureTestBackend;
use dbx_gpui::structure_editor::tab::structure_table_name;
use dbx_gpui::structure_editor::StructureEditor;
use dbx_gpui::table_data::meta::TableMetaCache;
use dbx_gpui::table_data::open_policy::OpenMode;
use dbx_gpui::table_data::surface::TableDataSurface;
use dbx_gpui::tabs::model::TabMode;
use dbx_gpui::workspace::Workspace;
use futures::future::LocalBoxFuture;
use gpui_kit::{px, size, AppContext as _, Entity, Focusable as _, Modifiers, TestAppContext, VisualTestContext};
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

/// Answers at once: two columns, the comment "people", no secondary rows.
#[derive(Default)]
struct FakeBackend;

fn ok<T: 'static>(value: T) -> LocalBoxFuture<'static, Result<T, String>> {
    Box::pin(async move { Ok(value) })
}

impl StructureMetadataBackend for FakeBackend {
    fn ensure_connected(&self, _: &str) -> LocalBoxFuture<'static, Result<(), String>> {
        ok(())
    }
    fn columns(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ColumnInfo>, String>> {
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
}

/// A workspace over the temp data dir `dir`: `c1` is SQLite on `dir/c1.db` (tables `users` and
/// `orders`), `m1` a MySQL connection nothing opens.
fn open_workspace(cx: &mut TestAppContext, dir: &Path, editor: Vec<(&'static str, Value)>) -> Harness {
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
    Harness { workspace, cx }
}

thread_local! {
    /// The requests the test `ViewDdlHook` handler received.
    static DDL_CALLS: RefCell<Vec<ViewDdlRequest>> = const { RefCell::new(Vec::new()) };
}

fn record_ddl(
    _: &mut Workspace,
    request: ViewDdlRequest,
    _: &mut gpui_kit::Window,
    _: &mut gpui_kit::Context<Workspace>,
) {
    DDL_CALLS.with(|calls| calls.borrow_mut().push(request));
}

fn ddl_calls() -> Vec<ViewDdlRequest> {
    DDL_CALLS.with(|calls| calls.borrow().clone())
}

// ---------------------------------------------------------------------------------------------
// Harness helpers
// ---------------------------------------------------------------------------------------------

fn tree_node(id: &str, label: &str, node_type: NodeType) -> TreeNode {
    let mut node = TreeNode::new(id, label, node_type);
    node.connection_id = Some("c1".into());
    node.database = Some("main".into());
    node
}

fn table_node(name: &str) -> TreeNode {
    tree_node(&format!("c1:main:__tables:{name}"), name, NodeType::Table)
}

impl Harness {
    /// What the sidebar emits for a menu row: the workspace's `on_object_action` runs it.
    fn emit(&mut self, action: ObjectAction, node: TreeNode) {
        let tree = self.cx.update(|_, cx| self.workspace.read(cx).sidebar_tree().clone());
        self.cx.update(|_, cx| {
            tree.update(cx, |_, cx| cx.emit(SidebarEvent::ObjectAction { action, node, selection: Vec::new() }))
        });
        self.cx.run_until_parked();
    }

    /// `(tab id, structureTableName)` of every structure tab, in strip order.
    fn structure_tabs(&mut self) -> Vec<(String, String)> {
        self.cx.update(|_, cx| {
            self.workspace
                .read(cx)
                .tab_store()
                .read(cx)
                .tabs()
                .iter()
                .filter(|tab| tab.mode == TabMode::Structure)
                .map(|tab| (tab.id.clone(), structure_table_name(tab).to_string()))
                .collect()
        })
    }

    fn editor(&mut self, id: &str) -> Entity<StructureEditor> {
        self.cx.update(|_, cx| self.workspace.read(cx).structure_editor(id)).expect("a structure editor")
    }

    /// A data tab of `table` on `c1`, loaded.
    fn open_data(&mut self, table: &str) -> Entity<TableDataSurface> {
        let mut node = table_node(table);
        node.id = format!("c1:main:__tables:{table}");
        let workspace = self.workspace.clone();
        self.cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.open_table_data(node, OpenMode::NewTab, window, cx))
        });
        let surface =
            self.cx.update(|_, cx| workspace.read(cx).active_data_surface(cx)).expect("the data tab is in front");
        let loaded = surface.clone();
        wait_until(&mut self.cx, |cx| cx.update(|_, cx| loaded.read(cx).grid().is_some()));
        // The header measures itself over a few frames.
        for _ in 0..3 {
            self.cx.simulate_resize(size(px(1280.), px(800.)));
            self.cx.run_until_parked();
        }
        surface
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.cx.run_until_parked();
    }
}

// ---------------------------------------------------------------------------------------------
// Sidebar (R8)
// ---------------------------------------------------------------------------------------------

/// `openStructureEditor` on a table row (`TR:155-157`): its structure tab, found again on a second ask.
#[gpui_kit::test]
fn sidebar_edit_structure_opens_tab(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), vec![]);
    h.emit(ObjectAction::EditStructure, table_node("users"));
    let tabs = h.structure_tabs();
    assert_eq!(tabs.iter().map(|(_, name)| name.as_str()).collect::<Vec<_>>(), ["users"]);
    let editor = h.editor(&tabs[0].0);
    assert!(!h.cx.update(|_, cx| editor.read(cx).is_create_mode()));
    // The same table again comes to the front and opens no second tab.
    h.emit(ObjectAction::EditStructure, table_node("users"));
    assert_eq!(h.structure_tabs().len(), 1);
    h.emit(ObjectAction::EditStructure, table_node("orders"));
    assert_eq!(h.structure_tabs().len(), 2);
}

/// `TR:159-164` and `TR:165-169`: a column opens Columns with its name in the search box; an index opens
/// Indexes.
#[gpui_kit::test]
fn sidebar_edit_column_opens_columns_with_search(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), vec![]);
    let mut column = tree_node("c1:main:users:name", "name (text)", NodeType::Column);
    column.table_name = Some("users".into());
    column.meta = Some(json!({ "name": "name" }));
    h.emit(ObjectAction::EditStructure, column);
    let tabs = h.structure_tabs();
    assert_eq!(tabs.len(), 1);
    let editor = h.editor(&tabs[0].0);
    assert_eq!(h.cx.update(|_, cx| editor.read(cx).active_tab()), TableInfoTab::Columns);
    let probe = editor.clone();
    wait_until(&mut h.cx, |cx| {
        cx.update(|_, cx| {
            probe.read(cx).column_search_input().is_some_and(|input| input.read(cx).text().to_string() == "name")
        })
    });

    let mut index = tree_node("c1:main:users:idx_name", "idx_name", NodeType::Index);
    index.table_name = Some("users".into());
    h.emit(ObjectAction::EditStructure, index);
    // The same table: one tab, bumped to Indexes.
    assert_eq!(h.structure_tabs().len(), 1);
    assert_eq!(h.cx.update(|_, cx| editor.read(cx).active_tab()), TableInfoTab::Indexes);

    // A column without a name does nothing.
    let mut blank = tree_node("c1:main:orders:", "  ", NodeType::Column);
    blank.table_name = Some("orders".into());
    h.emit(ObjectAction::EditStructure, blank);
    assert_eq!(h.structure_tabs().len(), 1);
}

/// `createTable` (`RH:4473-4483`): a create-mode tab from a database, schema or Tables folder row; it
/// never dedupes.
#[gpui_kit::test]
fn create_table_from_schema_opens_create_tab(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), vec![]);
    let mut schema = tree_node("c1:main:public", "public", NodeType::Schema);
    schema.schema = Some("public".into());
    h.emit(ObjectAction::CreateTable, schema.clone());
    h.emit(ObjectAction::CreateTable, schema);
    h.emit(ObjectAction::CreateTable, tree_node("c1:main", "main", NodeType::Database));
    let tabs = h.structure_tabs();
    assert_eq!(tabs.len(), 3, "create mode never reuses a tab");
    assert!(tabs.iter().all(|(_, name)| name.is_empty()));
    let editor = h.editor(&tabs[0].0);
    assert!(h.cx.update(|_, cx| editor.read(cx).is_create_mode()));
}

// ---------------------------------------------------------------------------------------------
// Data header (E7, R3)
// ---------------------------------------------------------------------------------------------

/// `CA:2053-2055`: the header button opens the table's structure tab.
#[gpui_kit::test]
fn data_header_edit_structure_opens_tab(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), vec![]);
    let surface = h.open_data("users");
    // The table has no structure tab yet; the button opens it.
    assert!(h.structure_tabs().is_empty());
    h.click("data-header-edit-structure");
    let tabs = h.structure_tabs();
    assert_eq!(tabs.iter().map(|(_, name)| name.as_str()).collect::<Vec<_>>(), ["users"]);
    // The structure tab is in front now; the data tab still has its grid.
    assert!(h.cx.update(|_, cx| surface.read(cx).grid().is_some()));
}

/// R3: View DDL is drawn but does nothing while no `ViewDdlHook` handler is installed; with one it
/// hands over the relation.
#[gpui_kit::test]
fn view_ddl_disabled_without_hook(cx: &mut TestAppContext) {
    DDL_CALLS.with(|calls| calls.borrow_mut().clear());
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), vec![]);
    let surface = h.open_data("users");
    h.click("data-header-view-ddl");
    assert!(ddl_calls().is_empty(), "no hook: the button is disabled");
    assert!(h.structure_tabs().is_empty());

    h.cx.update(|_, cx| cx.set_global(ViewDdlHook(Some(record_ddl))));
    // The header reads the hook when it draws.
    h.cx.update(|_, cx| surface.update(cx, |_, cx| cx.notify()));
    h.cx.run_until_parked();
    h.click("data-header-view-ddl");
    let calls = ddl_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        (calls[0].connection_id.as_str(), calls[0].database.as_str(), calls[0].name.as_str()),
        ("c1", "main", "users")
    );
    assert_eq!(calls[0].object_type, "TABLE");
}

// ---------------------------------------------------------------------------------------------
// Grid shortcut (DG:8797, DG:10260)
// ---------------------------------------------------------------------------------------------

/// A data tab's grid focused, `Mod+Shift+D` pressed: the structure tab's active tab afterwards.
fn shortcut_tab(cx: &mut TestAppContext, editor: Vec<(&'static str, Value)>) -> TableInfoTab {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), editor);
    let surface = h.open_data("users");
    let grid = h.cx.update(|_, cx| surface.read(cx).grid().cloned()).expect("a grid");
    h.cx.update(|window, cx| {
        let focus = grid.focus_handle(cx);
        window.focus(&focus, cx);
    });
    h.cx.simulate_keystrokes("secondary-shift-d");
    h.cx.run_until_parked();
    let tabs = h.structure_tabs();
    assert_eq!(tabs.len(), 1, "the shortcut opened the table's structure tab");
    let editor = h.editor(&tabs[0].0);
    h.cx.update(|_, cx| editor.read(cx).active_tab())
}

/// `DG:10747-10750`: the shortcut opens on `activeTableInfoTab`, from the `tableInfoActiveTab` setting.
/// Its default `ddl` has no tab yet (R2), so the editor falls back to Columns.
#[gpui_kit::test]
fn grid_shortcut_opens_structure_on_settings_tab(cx: &mut TestAppContext) {
    assert_eq!(shortcut_tab(cx, vec![("tableInfoActiveTab", json!("indexes"))]), TableInfoTab::Indexes);
}

#[gpui_kit::test]
fn grid_shortcut_default_ddl_tab_opens_columns(cx: &mut TestAppContext) {
    assert_eq!(shortcut_tab(cx, vec![]), TableInfoTab::Columns, "the default ddl opens Columns without a DDL hook");
}

// ---------------------------------------------------------------------------------------------
// Overflow menu (`ToolbarOverflowMenu.vue`, A2 #4)
// ---------------------------------------------------------------------------------------------

/// At the narrowest tier the overflow trigger is `h-6 w-6` (24 px) and its dropdown is `w-56`
/// (224 px) with `align="end"`: the menu's right edge sits on the trigger's right edge, whatever is
/// to the right of the data tab.
#[gpui_kit::test]
fn data_header_overflow_menu_aligns_end(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), vec![]);
    let _surface = h.open_data("users");
    let scale = h.cx.update(|_, cx| dbx_gpui::workspace::metrics::rem_scale(cx));
    // 680 px leaves the data tab 420 px beside the 260 px sidebar: the narrowest tier, with the
    // whole row (three 48 px chips, the toolbox, the wrench, the trigger) inside the window. Below
    // ~383 px the clipped row (`overflow-hidden`) puts the trigger out of reach, as in Vue.
    for _ in 0..4 {
        h.cx.simulate_resize(size(px(680.), px(800.)));
        h.cx.run_until_parked();
    }
    assert!(h.cx.debug_bounds("data-header-edit-structure").is_none(), "the narrowest tier");
    wait_until(&mut h.cx, |cx| cx.debug_bounds("data-header-overflow").is_some());
    let trigger = h.cx.debug_bounds("data-header-overflow").expect("the overflow trigger");
    assert!((f32::from(trigger.size.width) - 24. * scale).abs() < 0.5, "{:?}", trigger.size);
    assert!((f32::from(trigger.size.height) - 24. * scale).abs() < 0.5, "{:?}", trigger.size);

    h.click("data-header-overflow");
    wait_until(&mut h.cx, |cx| {
        cx.debug_bounds("context-menu")
            .is_some_and(|menu| (f32::from(menu.right()) - f32::from(trigger.right())).abs() <= 1.)
    });
    let menu = h.cx.debug_bounds("context-menu").expect("the menu");
    assert!(f32::from(menu.size.width) >= 224. * scale - 0.5, "{:?}", menu.size);
    assert!(menu.top() >= trigger.bottom() - px(1.), "the menu opens under the trigger");
}
