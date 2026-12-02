//! P3.5 Task 7: the object-source, Export Structure and Copy Structure As entries over a real workspace
//! (temp data dir, one local SQLite connection `c1`). Sources, save ports and structure reads are
//! fakes (`ObjectSourceTestBackend`, `ObjectSourceTestDeps`, `StructureExportTestBackend`): nothing
//! reaches a database except the quiet connect of `c1`. Written, not run (Q8: tests run at Build 3).
//!
//! The 5000 / 2000 ms toast durations are private to `Toast`, so the tests check the message text.
//!
//! Vue: `SidebarTreeRuntimeHost.vue` `:2496-2565` (`openObjectSourceDialog`), `ConnectionTree.vue`
//! `:2195-2205`, `App.vue` `:2541-2609`, `useSidebarTreeExportRuntime.ts` `:115-264`,
//! `SidebarTreeItemDialogs.vue` `:418-443`.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use dbx_core::db::{ObjectSource, ObjectSourceKind};
use dbx_core::models::connection::ConnectionConfig;
use dbx_core::types::ColumnInfo;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connection_dialog::overlay;
use dbx_gpui::ddl::cache::{DdlBackend, DdlCache, DdlStore, ObjectDdlRequest};
use dbx_gpui::ddl::export_structure::{StructureExportBackend, StructureExportTestBackend, StructurePreviewDialog};
use dbx_gpui::ddl::view_dialog::DdlViewState;
use dbx_gpui::editor::context_menu::{ObjectAction as EditorAction, ObjectTarget};
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::object_source::dialog::{DialogDeps, ObjectSourceDialog, SavePortsFactory};
use dbx_gpui::object_source::service::{ObjectSourceBackend, ObjectSourceSavePorts, ObjectSourceTarget, SaveRequest};
use dbx_gpui::objects::sidebar::ObjectAction;
use dbx_gpui::query::executor::QueryTarget;
use dbx_gpui::query::guarded::Guarded;
use dbx_gpui::query::target::join_templates;
use dbx_gpui::query::QuerySurfaceEvent;
use dbx_gpui::services;
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::settings::SettingsStore;
use dbx_gpui::sidebar::node::{NodeType, TreeNode};
use dbx_gpui::sidebar::view::SidebarEvent;
use dbx_gpui::table_data::meta::TableMetaCache;
use dbx_gpui::tabs::model::TabRecord;
use dbx_gpui::workspace::object_actions::ddl_source::{
    ObjectSourceDialogHost, ObjectSourceTestBackend, ObjectSourceTestDeps,
};
use dbx_gpui::workspace::title_bar::Toast;
use dbx_gpui::workspace::Workspace;
use futures::future::{self, LocalBoxFuture};
use futures::FutureExt as _;
use gpui_kit::{
    px, size, AppContext as _, AsyncApp, BorrowAppContext as _, Entity, Focusable as _, TestAppContext,
    VisualTestContext,
};
use rusqlite::Connection;
use serde_json::{json, Value};

// ---------------------------------------------------------------------------------------- fakes

/// What the source backend was asked and how it answers.
#[derive(Default)]
struct SourceScript {
    calls: RefCell<Vec<(String, ObjectSourceKind)>>,
    /// The `relation_name` of every call.
    relations: RefCell<Vec<Option<String>>>,
    fail: RefCell<Option<String>>,
}

struct FakeSource(Rc<SourceScript>);

impl ObjectSourceBackend for FakeSource {
    fn object_source(
        &self,
        target: &ObjectSourceTarget,
        kind: ObjectSourceKind,
    ) -> LocalBoxFuture<'static, Result<ObjectSource, String>> {
        let script = self.0.clone();
        let (name, schema) = (target.name.clone(), target.schema.clone());
        script.relations.borrow_mut().push(target.relation_name.clone());
        async move {
            script.calls.borrow_mut().push((name.clone(), kind.clone()));
            if let Some(message) = script.fail.borrow().clone() {
                return Err(message);
            }
            Ok(ObjectSource {
                source: format!("CREATE VIEW {name} AS SELECT 1"),
                name,
                object_type: kind,
                schema,
                editable: None,
            })
        }
        .boxed_local()
    }
}

/// The dialog's save ports: the guard proceeds, every statement is recorded.
#[derive(Default)]
struct PortsScript {
    executed: RefCell<Vec<String>>,
    saves: Cell<usize>,
    /// When set, the first statement built waits for it before it runs.
    gate: RefCell<Option<futures::channel::oneshot::Receiver<()>>>,
}

struct FakePorts(Rc<PortsScript>);

impl ObjectSourceSavePorts for FakePorts {
    fn run_guarded(
        &mut self,
        _review_sql: String,
        execute: LocalBoxFuture<'static, Result<(), String>>,
    ) -> LocalBoxFuture<'static, Guarded<()>> {
        self.0.saves.set(self.0.saves.get() + 1);
        async move {
            match execute.await {
                Ok(()) => Guarded::Done(()),
                Err(message) => Guarded::Failed(message),
            }
        }
        .boxed_local()
    }

    fn execute_statement(&self, sql: String) -> LocalBoxFuture<'static, Result<(), String>> {
        let script = self.0.clone();
        let gate = script.gate.borrow_mut().take();
        async move {
            if let Some(gate) = gate {
                let _ = gate.await;
            }
            script.executed.borrow_mut().push(sql);
            Ok(())
        }
        .boxed_local()
    }

    fn execute_in_transaction(&self, statements: Vec<String>) -> LocalBoxFuture<'static, Result<(), String>> {
        let script = self.0.clone();
        async move {
            script.executed.borrow_mut().extend(statements);
            Ok(())
        }
        .boxed_local()
    }
}

/// The structure reads: one `CREATE TABLE <label> (id int)` per target and two columns.
#[derive(Default)]
struct StructureScript {
    ddl_calls: RefCell<Vec<String>>,
    column_calls: RefCell<Vec<String>>,
    fail_ddl: RefCell<Option<String>>,
    fail_columns: RefCell<Option<String>>,
}

struct FakeStructure(Rc<StructureScript>);

fn column(name: &str, data_type: &str, pk: bool, nullable: bool) -> ColumnInfo {
    serde_json::from_value(json!({
        "name": name, "data_type": data_type, "is_nullable": nullable, "column_default": null,
        "is_primary_key": pk, "extra": null, "comment": null,
        "numeric_precision": null, "numeric_scale": null, "character_maximum_length": null,
    }))
    .expect("column")
}

fn target_key(target: &TreeNode) -> String {
    format!("{}:{}", target.connection_id.as_deref().unwrap_or_default(), target.label)
}

impl StructureExportBackend for FakeStructure {
    fn export_ddl(&self, target: &TreeNode) -> LocalBoxFuture<'static, Result<String, String>> {
        let script = self.0.clone();
        let (key, label) = (target_key(target), target.label.clone());
        async move {
            script.ddl_calls.borrow_mut().push(key);
            if let Some(message) = script.fail_ddl.borrow().clone() {
                return Err(message);
            }
            // Vue trims each part (`SER:143`).
            Ok(format!("  CREATE TABLE {label} (id int)\n"))
        }
        .boxed_local()
    }

    fn columns(&self, target: &TreeNode) -> LocalBoxFuture<'static, Result<Vec<ColumnInfo>, String>> {
        let script = self.0.clone();
        let key = target_key(target);
        async move {
            script.column_calls.borrow_mut().push(key);
            if let Some(message) = script.fail_columns.borrow().clone() {
                return Err(message);
            }
            Ok(vec![column("id", "int", true, false), column("name", "text", false, true)])
        }
        .boxed_local()
    }
}

/// A DDL cache store with nothing in it; the cache's memory tier is what the tests look at.
struct NullStore;

impl DdlStore for NullStore {
    fn load(&self, _key: String) -> LocalBoxFuture<'static, Option<Value>> {
        future::ready(None).boxed_local()
    }

    fn save(&self, _key: String, _payload: Value) -> LocalBoxFuture<'static, ()> {
        future::ready(()).boxed_local()
    }

    fn delete_prefix(&self, _prefix: String) -> LocalBoxFuture<'static, ()> {
        future::ready(()).boxed_local()
    }

    fn now_ms(&self) -> i64 {
        1_700_000_000_000
    }
}

struct FakeDdl;

impl DdlBackend for FakeDdl {
    fn display_ddl(&self, request: &ObjectDdlRequest) -> LocalBoxFuture<'static, Result<String, String>> {
        let name = request.table_name.clone();
        future::ready(Ok(format!("CREATE VIEW {name} AS SELECT 1"))).boxed_local()
    }
}

// -------------------------------------------------------------------------------------- harness

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

fn sqlite(file: &Path) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "c1", "name": "Conn c1", "db_type": "sqlite", "host": file.to_string_lossy(), "port": 0,
        "username": "", "password": "",
    }))
    .expect("sqlite config")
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
    source: Rc<SourceScript>,
    ports: Rc<PortsScript>,
    structure: Rc<StructureScript>,
    cache: DdlCache,
}

/// A workspace over `dir` with the SQLite connection `c1`; `mode` is `routineSourceOpenMode`.
fn open_workspace(cx: &mut TestAppContext, dir: &Path, mode: &str) -> Harness {
    cx.executor().allow_parking();
    let file = dir.join("c1.db");
    Connection::open(&file)
        .unwrap()
        .execute_batch(
            "CREATE TABLE users(id integer primary key, name text); CREATE TABLE orders(id integer primary key); \
             CREATE VIEW v1 AS SELECT id FROM users;",
        )
        .unwrap();
    let services = services::open(AppPaths::at(dir.join("data"))).expect("services");
    block(services.connections().upsert(sqlite(&file))).expect("save connection");
    let rt = services::runtime().unwrap();
    let settings = SettingsStore::open(services.storage.clone(), rt).expect("settings");
    let mut editor_settings = EditorSettingsView::load(&services.storage, rt);
    editor_settings.set_raw("routineSourceOpenMode", json!(mode));

    let source = Rc::new(SourceScript::default());
    let ports = Rc::new(PortsScript::default());
    let structure = Rc::new(StructureScript::default());
    let factory: SavePortsFactory = {
        let ports = ports.clone();
        Rc::new(move |_: &SaveRequest, _: AsyncApp| -> Box<dyn ObjectSourceSavePorts> {
            Box::new(FakePorts(ports.clone()))
        })
    };
    let backend: Rc<dyn ObjectSourceBackend> = Rc::new(FakeSource(source.clone()));
    let deps =
        DialogDeps::new(backend.clone(), factory).with_formatter(Rc::new(|sql, _, _| Box::pin(async move { sql })));
    let structure_backend: Rc<dyn StructureExportBackend> = Rc::new(FakeStructure(structure.clone()));
    let cache_slot = Rc::new(RefCell::new(None));
    let cache_out = cache_slot.clone();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        dbx_gpui::editor::init(cx);
        cx.set_global(services.clone());
        cx.set_global(settings);
        cx.set_global(editor_settings);
        cx.set_global(I18n::new(Locale::En));
        cx.set_global(TableMetaCache::new());
        let cache = DdlCache::new(Rc::new(NullStore), cx.foreground_executor().clone());
        cx.set_global(cache.clone());
        *cache_out.borrow_mut() = Some(cache);
        dbx_gpui::ddl::install(&services, cx);
        cx.set_global(ObjectSourceTestBackend(backend));
        cx.set_global(ObjectSourceTestDeps(deps));
        cx.set_global(StructureExportTestBackend(structure_backend));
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
    let cache = cache_slot.borrow_mut().take().expect("cache");
    Harness { workspace, cx, source, ports, structure, cache }
}

fn node(connection: &str, label: &str, node_type: NodeType) -> TreeNode {
    let mut node = TreeNode::new(&format!("{connection}:main:{label}"), label, node_type);
    node.connection_id = Some(connection.into());
    node.database = Some("main".into());
    node
}

fn view_node() -> TreeNode {
    node("c1", "v1", NodeType::View)
}

fn table_node(connection: &str, label: &str) -> TreeNode {
    node(connection, label, NodeType::Table)
}

impl Harness {
    /// What the sidebar emits for a menu row: the workspace's `on_object_action` runs it.
    fn emit(&mut self, action: ObjectAction, node: TreeNode, selection: Vec<TreeNode>) {
        self.emit_event(SidebarEvent::ObjectAction { action, node, selection });
    }

    fn emit_event(&mut self, event: SidebarEvent) {
        let tree = self.cx.update(|_, cx| self.workspace.read(cx).sidebar_tree().clone());
        self.cx.update(|_, cx| tree.update(cx, |_, cx| cx.emit(event)));
        self.cx.run_until_parked();
    }

    fn source_tabs(&mut self) -> Vec<TabRecord> {
        self.cx.update(|_, cx| {
            self.workspace
                .read(cx)
                .tab_store()
                .read(cx)
                .tabs()
                .iter()
                .filter(|tab| tab.title.starts_with("Source - "))
                .cloned()
                .collect()
        })
    }

    fn wait_source_tabs(&mut self, count: usize) -> Vec<TabRecord> {
        let workspace = self.workspace.clone();
        wait_until(&mut self.cx, |cx| {
            cx.update(|_, cx| {
                workspace
                    .read(cx)
                    .tab_store()
                    .read(cx)
                    .tabs()
                    .iter()
                    .filter(|t| t.title.starts_with("Source - "))
                    .count()
                    >= count
            })
        });
        self.source_tabs()
    }

    fn source_dialog(&mut self) -> Option<Entity<ObjectSourceDialog>> {
        self.cx.update(|window, cx| {
            overlay::host(window, cx)
                .and_then(|host| host.read(cx).dialog().cloned())
                .and_then(|view| view.downcast::<ObjectSourceDialogHost>().ok())
                .map(|host| host.read(cx).dialog().clone())
        })
    }

    fn wait_source_dialog(&mut self) -> Entity<ObjectSourceDialog> {
        wait_until(&mut self.cx, |cx| {
            cx.update(|window, cx| {
                overlay::host(window, cx).is_some_and(|host| {
                    host.read(cx).dialog().is_some_and(|view| view.clone().downcast::<ObjectSourceDialogHost>().is_ok())
                })
            })
        });
        let dialog = self.source_dialog().expect("the object-source dialog is open");
        let probe = dialog.clone();
        wait_until(&mut self.cx, |cx| cx.update(|_, cx| !probe.read(cx).state().loading));
        dialog
    }

    fn preview(&mut self) -> Entity<StructurePreviewDialog> {
        wait_until(&mut self.cx, |cx| {
            cx.update(|window, cx| {
                overlay::host(window, cx)
                    .and_then(|host| host.read(cx).dialog().cloned())
                    .is_some_and(|view| view.downcast::<StructurePreviewDialog>().is_ok())
            })
        });
        self.cx.update(|window, cx| {
            overlay::host(window, cx)
                .and_then(|host| host.read(cx).dialog().cloned())
                .and_then(|view| view.downcast::<StructurePreviewDialog>().ok())
                .expect("the structure preview is open")
        })
    }

    fn wait_preview_settled(&mut self, dialog: &Entity<StructurePreviewDialog>) -> DdlViewState {
        let probe = dialog.clone();
        wait_until(&mut self.cx, |cx| cx.update(|_, cx| *probe.read(cx).state() != DdlViewState::Loading));
        self.cx.update(|_, cx| dialog.read(cx).state().clone())
    }

    fn toast(&mut self) -> Option<String> {
        self.cx.update(|_, cx| Toast::message(cx).map(|message| message.to_string()))
    }

    fn wait_toast(&mut self, text: &str) {
        let text = text.to_string();
        wait_until(&mut self.cx, |cx| cx.update(|_, cx| Toast::message(cx).as_deref() == Some(text.as_str())));
    }

    /// The editor context menu's object action on a fresh query tab (`QE:1888-1906`).
    fn emit_editor_action(&mut self, action: EditorAction, target: ObjectTarget) {
        let workspace = self.workspace.clone();
        let surface = self.cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.open_query_tab(
                    QueryTarget { connection_id: "c1".into(), database: "main".into(), schema: None, catalog: None },
                    None,
                    None,
                    window,
                    cx,
                )
            })
        });
        self.cx.run_until_parked();
        self.cx.update(|_, cx| surface.update(cx, |_, cx| cx.emit(QuerySurfaceEvent::ObjectAction { action, target })));
        self.cx.run_until_parked();
    }

    /// Fills the DDL cache's memory with `v1`'s DDL, as a View DDL open does.
    fn seed_ddl_cache(&mut self) {
        let request = ObjectDdlRequest {
            connection_id: "c1".into(),
            database: "main".into(),
            schema: "main".into(),
            table_name: "v1".into(),
            object_type: Some(ObjectSourceKind::View),
            catalog: None,
        };
        let cache = self.cache.clone();
        self.cx.update(|_, cx| {
            cx.spawn(async move |_| {
                let backend: Rc<dyn DdlBackend> = Rc::new(FakeDdl);
                let _ = cache.load(&request, false, backend).await;
            })
            .detach()
        });
        self.cx.run_until_parked();
        assert_eq!(self.cache.memory_len(), 1, "the DDL is cached");
    }
}

fn editor_view_target() -> ObjectTarget {
    ObjectTarget { name: "v1".into(), database: String::new(), schema: None, kind: Some("view".into()) }
}

// ----------------------------------------------------------------------------- source, tab mode

/// `openObjectSourceDialog(false)` in query-tab mode (`RH:2509-2550`): a `Source - v1` tab with the
/// loaded source and `objectSource` (the sidebar list allows an editable view).
#[gpui_kit::test]
fn view_source_query_tab_mode_opens_source_tab(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), "query-tab");
    h.emit(ObjectAction::ViewSource, view_node(), vec![view_node()]);
    let tabs = h.wait_source_tabs(1);
    assert_eq!(tabs.len(), 1);
    assert_eq!(tabs[0].title, "Source - v1");
    let source = tabs[0].object_source().expect("an editable view keeps its object source");
    assert_eq!((source.name.as_str(), source.object_type.clone()), ("v1", ObjectSourceKind::View));
    assert_eq!(source.schema.as_deref(), Some("main"), "`schema || database`");
    assert_eq!(h.source.calls.borrow().as_slice(), &[("v1".to_string(), ObjectSourceKind::View)]);
    assert!(h.source_dialog().is_none(), "no dialog in query-tab mode");
    // A second open finds the tab again (`QS:2563`).
    h.emit(ObjectAction::ViewSource, view_node(), vec![view_node()]);
    h.cx.run_until_parked();
    assert_eq!(h.source_tabs().len(), 1);
}

/// `RH:2509`: query-tab mode ignores `initialEditing`; Edit View opens the same tab as View Source.
#[gpui_kit::test]
fn edit_view_in_query_tab_mode_same_as_view_source(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), "query-tab");
    h.emit(ObjectAction::EditView, view_node(), vec![view_node()]);
    let tabs = h.wait_source_tabs(1);
    assert_eq!(tabs[0].title, "Source - v1");
    assert!(tabs[0].object_source().is_some());
    assert!(h.source_dialog().is_none());
    // The same row through View Source reuses that tab.
    h.emit(ObjectAction::ViewSource, view_node(), vec![view_node()]);
    h.cx.run_until_parked();
    assert_eq!(h.source_tabs().len(), 1);
}

/// `RH:1086`, `:1478`: activating a source row opens its source (`open-source`).
#[gpui_kit::test]
fn row_activation_opens_source(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), "query-tab");
    h.emit_event(SidebarEvent::OpenSource { node: view_node() });
    let tabs = h.wait_source_tabs(1);
    assert_eq!(tabs[0].title, "Source - v1");
}

/// `RH:2552`: a failed load toasts the message (5000 ms) and opens nothing.
#[gpui_kit::test]
fn open_failure_toasts_message(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), "query-tab");
    *h.source.fail.borrow_mut() = Some("permission denied for view v1".into());
    h.emit(ObjectAction::ViewSource, view_node(), vec![view_node()]);
    h.wait_toast("permission denied for view v1");
    assert!(h.source_tabs().is_empty());
}

// ------------------------------------------------------------------------------ source, dialog

/// `emit("open-object-source", node, initialEditing)` (`RH:2557`): the dialog opens in edit mode for
/// Edit View, and closes through its own Close.
#[gpui_kit::test]
fn dialog_mode_opens_dialog_with_initial_editing(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), "dialog");
    h.emit(ObjectAction::EditView, view_node(), vec![view_node()]);
    let dialog = h.wait_source_dialog();
    assert!(h.cx.update(|_, cx| dialog.read(cx).state().editing), "Edit View starts editing");
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).target().name.clone()), "v1");
    assert!(h.source_tabs().is_empty(), "no tab in dialog mode");

    h.cx.update(|_, cx| dialog.update(cx, |dialog, cx| dialog.close(cx)));
    h.cx.run_until_parked();
    assert!(h.source_dialog().is_none(), "Close closes the dialog layer");

    // View Source opens it read-only.
    h.emit(ObjectAction::ViewSource, view_node(), vec![view_node()]);
    let dialog = h.wait_source_dialog();
    assert!(!h.cx.update(|_, cx| dialog.read(cx).state().editing));
}

/// `CT:2195-2205`: a saved sidebar dialog invalidates the object's metadata and DDL. The row itself is
/// not in the tree here, so its reload is not checked (scenario S7.3 looks at it).
#[gpui_kit::test]
fn dialog_save_invalidates_object_ddl(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), "dialog");
    h.seed_ddl_cache();
    h.emit(ObjectAction::EditView, view_node(), vec![view_node()]);
    let dialog = h.wait_source_dialog();
    h.cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.save(window, cx)));
    let ports = h.ports.clone();
    wait_until(&mut h.cx, |_| !ports.executed.borrow().is_empty());
    let cache = h.cache.clone();
    wait_until(&mut h.cx, |_| cache.memory_len() == 0);
    assert_eq!(h.ports.saves.get(), 1, "one guarded save");
}

/// `ChangeOpenMode` (`RH:6035`): the settings page opens on Navigation.
#[gpui_kit::test]
fn change_open_mode_opens_navigation_settings(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), "query-tab");
    assert!(!h.cx.update(|_, cx| h.workspace.read(cx).settings_open()));
    h.emit(ObjectAction::ChangeOpenMode, view_node(), vec![view_node()]);
    h.cx.run_until_parked();
    assert!(h.cx.update(|_, cx| h.workspace.read(cx).settings_open()));
    let workspace = h.workspace.clone();
    let category = h.cx.update(|_, cx| {
        let group = workspace.read(cx).editor_workspace().read(cx).focused_group(cx)?;
        let page = group.read(cx).settings_page()?.clone();
        Some(page.read(cx).active_category())
    });
    let category = category.expect("the focused group shows the settings page");
    assert_eq!(category, dbx_gpui::workspace::settings_page::SettingsCategory::Navigation);
}

/// Review B1: closing the dialog while its save runs does not cancel the save, and the workspace's
/// saved handling (the object's DDL invalidation, `CT:2195-2205`) still runs. Vue keeps the dialog
/// mounted after `update:open false` (`CT:2719-2734`), so its `saveSource` ends and emits `saved`.
#[gpui_kit::test]
fn closing_dialog_mid_save_still_saves_and_invalidates(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), "dialog");
    h.seed_ddl_cache();
    let (release, gate) = futures::channel::oneshot::channel();
    *h.ports.gate.borrow_mut() = Some(gate);
    h.emit(ObjectAction::EditView, view_node(), vec![view_node()]);
    let dialog = h.wait_source_dialog();
    h.cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.save(window, cx)));
    h.cx.run_until_parked();
    assert_eq!(h.ports.saves.get(), 1, "the guard passed");
    assert!(h.ports.executed.borrow().is_empty(), "the statement is still running");

    // Close: the host closes and drops the dialog; the test lets go of its handle too.
    h.cx.update(|_, cx| dialog.update(cx, |dialog, cx| dialog.close(cx)));
    let weak = dialog.downgrade();
    drop(dialog);
    h.cx.run_until_parked();
    assert!(h.source_dialog().is_none(), "the dialog layer is closed");
    // The host lets go of the dialog a frame later (`ObjectSourceDialogHost::close` defers its drop).
    wait_until(&mut h.cx, |_| weak.upgrade().is_none());
    assert_eq!(h.cache.memory_len(), 1, "nothing is invalidated before the save ends");

    release.send(()).expect("the statement waits");
    let ports = h.ports.clone();
    wait_until(&mut h.cx, |_| ports.executed.borrow().len() == 1);
    let cache = h.cache.clone();
    wait_until(&mut h.cx, |_| cache.memory_len() == 0);
    h.wait_toast("Source saved");
}

/// Review B2: with a structure tab in front, Mod+S in the source dialog's editor saves the source; the
/// structure editor's keystroke interceptor leaves a key alone while a dialog is open (Vue: the
/// dialog's handler runs first and `defaultPrevented` stops the editor's, `TSE:3830`).
#[gpui_kit::test]
fn mod_s_in_source_dialog_with_structure_tab_saves_source(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), "dialog");
    let workspace = h.workspace.clone();
    let request = dbx_gpui::structure_editor::tab::StructureTabRequest {
        connection_id: "c1".into(),
        database: "main".into(),
        schema: None,
        catalog: None,
        table_name: "users".into(),
        initial_tab: None,
        initial_target: None,
    };
    h.cx.update(|window, cx| workspace.update(cx, |workspace, cx| workspace.open_table_structure(request, window, cx)))
        .expect("the structure tab opened");
    h.cx.run_until_parked();
    assert!(h.cx.update(|_, cx| workspace.read(cx).active_structure_editor(cx).is_some()));

    h.emit(ObjectAction::EditView, view_node(), vec![view_node()]);
    let dialog = h.wait_source_dialog();
    assert!(h.cx.update(|_, cx| workspace.read(cx).active_structure_editor(cx).is_some()), "still in front");
    h.cx.update(|window, cx| {
        window.activate_window();
        let draft = dialog.read(cx).draft_editor().expect("Edit View starts editing").clone();
        window.focus(&draft.focus_handle(cx), cx);
    });
    h.cx.run_until_parked();
    h.cx.simulate_keystrokes("cmd-s");
    let ports = h.ports.clone();
    wait_until(&mut h.cx, |_| ports.saves.get() == 1);
    wait_until(&mut h.cx, |_| ports.executed.borrow().len() == 1);
    assert!(ports.executed.borrow()[0].contains("v1"), "the view's source was saved");
}

fn trigger_node() -> TreeNode {
    let mut trigger = node("c1", "trg1", NodeType::Trigger);
    trigger.table_name = Some("users".into());
    trigger
}

/// Review B6: query-tab mode loads a trigger's source without its table (`RH:2520-2528`,
/// `APP:2562-2570`)...
#[gpui_kit::test]
fn trigger_source_in_query_tab_mode_omits_relation_name(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), "query-tab");
    h.emit(ObjectAction::ViewSource, trigger_node(), vec![trigger_node()]);
    let tabs = h.wait_source_tabs(1);
    assert_eq!(tabs[0].title, "Source - trg1");
    assert_eq!(h.source.relations.borrow().as_slice(), &[None]);
}

/// ...while the dialog passes it (`CT:2726`).
#[gpui_kit::test]
fn trigger_source_in_dialog_mode_passes_relation_name(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), "dialog");
    h.emit(ObjectAction::ViewSource, trigger_node(), vec![trigger_node()]);
    h.wait_source_dialog();
    assert_eq!(h.source.relations.borrow().as_slice(), &[Some("users".to_string())]);
}

// ----------------------------------------------------------------------------------- the editor

/// `onOpenObjectSource` (`APP:2541-2600`): by mode, a query tab (never reused, `APP:2573`) or the dialog.
#[gpui_kit::test]
fn editor_view_source_routes_by_mode(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), "query-tab");
    h.emit_editor_action(EditorAction::ViewSource, editor_view_target());
    let tabs = h.wait_source_tabs(1);
    assert_eq!(tabs[0].title, "Source - v1");
    assert_eq!(tabs[0].object_source().map(|source| source.object_type), Some(ObjectSourceKind::View));
    // Edit View in the editor opens another tab: the editor path never dedupes.
    h.emit_editor_action(EditorAction::EditView, editor_view_target());
    h.wait_source_tabs(2);
    assert_eq!(h.source_tabs().len(), 2);
    assert!(h.source_dialog().is_none());

    // The setting flips to the dialog.
    h.cx.update(|_, cx| {
        cx.update_global::<EditorSettingsView, _>(|settings, _| {
            settings.set_raw("routineSourceOpenMode", json!("dialog"))
        })
    });
    h.emit_editor_action(EditorAction::EditView, editor_view_target());
    let dialog = h.wait_source_dialog();
    assert!(h.cx.update(|_, cx| dialog.read(cx).state().editing), "Edit View starts editing");
    assert_eq!(h.source_tabs().len(), 2, "no third tab");
}

/// `onQueryEditorObjectSourceSaved` (`APP:2604-2609`): the saved object's metadata is invalidated.
/// The completion reload of the database's query tabs is `QuerySurface::reload_schema`, which has no
/// observable output here.
#[gpui_kit::test]
fn editor_dialog_save_invalidates_metadata_and_completion(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), "dialog");
    h.seed_ddl_cache();
    h.emit_editor_action(EditorAction::EditView, editor_view_target());
    let dialog = h.wait_source_dialog();
    h.cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.save(window, cx)));
    let ports = h.ports.clone();
    wait_until(&mut h.cx, |_| !ports.executed.borrow().is_empty());
    let cache = h.cache.clone();
    wait_until(&mut h.cx, |_| cache.memory_len() == 0);
}

// ------------------------------------------------------------------------------ Export Structure

/// `exportStructure` (`SER:129-152`): each target's portable DDL on its own connection, trimmed and
/// joined with `joinExportedDdls`.
#[gpui_kit::test]
fn export_structure_loads_portable_ddl_per_target_and_joins(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), "query-tab");
    let (users, orders) = (table_node("c1", "users"), table_node("c2", "orders"));
    h.emit(ObjectAction::ExportStructure, users.clone(), vec![users, orders]);
    let dialog = h.preview();
    let state = h.wait_preview_settled(&dialog);
    let expected =
        join_templates(&["CREATE TABLE users (id int)".to_string(), "CREATE TABLE orders (id int)".to_string()]);
    assert_eq!(state, DdlViewState::Ready(expected));
    assert_eq!(h.structure.ddl_calls.borrow().as_slice(), ["c1:users".to_string(), "c2:orders".to_string()]);
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).file_name().to_string()), "structures.sql");
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).title(cx)), "Structure - 2 objects");
}

#[gpui_kit::test]
fn export_structure_error_shows_message(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), "query-tab");
    *h.structure.fail_ddl.borrow_mut() = Some("no such table".into());
    let users = table_node("c1", "users");
    h.emit(ObjectAction::ExportStructure, users.clone(), vec![users]);
    let dialog = h.preview();
    assert_eq!(h.wait_preview_settled(&dialog), DdlViewState::Failed("no such table".into()));
    assert!(h.cx.update(|_, cx| dialog.read(cx).actions_disabled()), "Copy and Save are disabled");
}

/// `saveStructurePreview` (`SER:256-264`): the panel opens, the file is written, `grid.exported`.
#[gpui_kit::test]
fn export_structure_save_writes_file_and_toasts(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), "query-tab");
    let users = table_node("c1", "users");
    h.emit(ObjectAction::ExportStructure, users.clone(), vec![users]);
    let dialog = h.preview();
    let state = h.wait_preview_settled(&dialog);
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).file_name().to_string()), "users.sql");
    h.cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.save(window, cx)));
    h.cx.run_until_parked();
    assert!(h.cx.did_prompt_for_new_path(), "the save panel opens");
    let path = dir.path().join("users.sql");
    let chosen = path.clone();
    h.cx.simulate_new_path_selection(move |_| Some(chosen.clone()));
    let written = path.clone();
    wait_until(&mut h.cx, |_| written.exists());
    h.wait_toast("Exported");
    let DdlViewState::Ready(sql) = state else { panic!("{state:?}") };
    assert_eq!(std::fs::read_to_string(&path).unwrap(), sql);
}

#[gpui_kit::test]
fn export_structure_cancelled_panel_writes_nothing(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), "query-tab");
    let users = table_node("c1", "users");
    h.emit(ObjectAction::ExportStructure, users.clone(), vec![users]);
    let dialog = h.preview();
    h.wait_preview_settled(&dialog);
    h.cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.save(window, cx)));
    h.cx.run_until_parked();
    assert!(h.cx.did_prompt_for_new_path());
    h.cx.simulate_new_path_selection(|_| None);
    h.cx.run_until_parked();
    assert!(!dir.path().join("users.sql").exists());
    assert_eq!(h.toast(), None, "no toast after a cancelled panel");
}

// ------------------------------------------------------------------------- Copy Structure As

/// `copyStructureAs` (`SER:214-221`): the TSV goes to the clipboard and `structureDocCopied` shows.
#[gpui_kit::test]
fn copy_structure_as_toasts_copied(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), "query-tab");
    let users = table_node("c1", "users");
    h.emit(ObjectAction::CopyStructureTsv, users.clone(), vec![users]);
    h.wait_toast("Structure copied");
    let text = h.cx.update(|_, cx| cx.read_from_clipboard()).and_then(|item| item.text());
    assert_eq!(
        text.as_deref(),
        Some("Column\tType\tPrimary Key\tNullable\tDefault\tComment\nid\tint\tYes\tNo\t\t\nname\ttext\tNo\tYes\t\t\n")
    );
    assert_eq!(h.structure.column_calls.borrow().as_slice(), ["c1:users".to_string()]);

    // Markdown, on a different target.
    let orders = table_node("c1", "orders");
    h.emit(ObjectAction::CopyStructureMarkdown, orders.clone(), vec![orders]);
    wait_until(&mut h.cx, |cx| {
        cx.update(|_, cx| {
            cx.read_from_clipboard().and_then(|item| item.text()).is_some_and(|text| text.starts_with("### "))
        })
    });
}

/// `SER:228`: a column load failure toasts `grid.copyFailed` and copies nothing.
#[gpui_kit::test]
fn copy_structure_as_column_failure_toasts(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), "query-tab");
    *h.structure.fail_columns.borrow_mut() = Some("boom".into());
    let users = table_node("c1", "users");
    h.emit(ObjectAction::CopyStructureTsv, users.clone(), vec![users]);
    h.wait_toast("Copy failed: boom");
    assert!(h.cx.update(|_, cx| cx.read_from_clipboard()).is_none(), "nothing was copied");
}
