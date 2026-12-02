//! P3.5 Task 2: the View DDL dialog and multi-select View DDL over a real workspace. The DDL cache's
//! store and backend are fakes (`FakeStore`, `FakeBackend`, installed through `DdlTestBackend`); the
//! multi-select tab reads the temp SQLite file the data tabs use. Temp data dirs only; never the
//! owner's data or the Keychain.
//!
//! Vue: `DdlViewDialog.vue` (`:112-137` load, `:140-151` open watch, `:243-248` copy, `:272-280` retry
//! and the switch, `:288-331` template), `SidebarTreeRuntimeHost.vue:2134-2165` (`openDdl`,
//! `openDdlForSelection`), `ConnectionTree.vue:2027-2046`, `App.vue:2527-2532`.
//!
//! Covered by unit tests instead (they need no window): the pure rules in `ddl/display.rs` and
//! `ddl/view_dialog.rs`, the multi-select target rule in `workspace/ddl_view.rs`, the menu rows in
//! `sidebar/menus.rs` (`p3_5_view_ddl_rows_are_real`) and the shortcut key in `sidebar/view/tests_menu.rs`
//! (`view_ddl_shortcut_on_selected_view_asks_for_view_ddl`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connection_dialog::overlay;
use dbx_gpui::ddl::cache::{encode_envelope, DdlBackend, DdlCache, DdlStore, ObjectDdlRequest};
use dbx_gpui::ddl::view_dialog::{DdlTestBackend, DdlViewDialog, DdlViewState};
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::objects::sidebar::ObjectAction;
use dbx_gpui::services::{self, Services};
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::settings::SettingsStore;
use dbx_gpui::sidebar::node::{NodeType, TreeNode};
use dbx_gpui::sidebar::view::SidebarEvent;
use dbx_gpui::structure_editor::ddl_hook::{view_ddl_handler, ViewDdlRequest};
use dbx_gpui::table_data::meta::TableMetaCache;
use dbx_gpui::table_data::open_policy::OpenMode;
use dbx_gpui::tabs::model::TabMode;
use dbx_gpui::workspace::title_bar::Toast;
use dbx_gpui::workspace::Workspace;
use futures::channel::oneshot;
use futures::future::LocalBoxFuture;
use gpui_kit::component::input::Search;
use gpui_kit::{
    point, px, size, AppContext as _, BorrowAppContext as _, Entity, Focusable as _, Modifiers, MouseButton,
    TestAppContext, VisualTestContext,
};
use rusqlite::Connection;
use serde_json::{json, Value};

const NOW: i64 = 1_700_000_000_000;

// ---------------------------------------------------------------------------------------------
// Fakes
// ---------------------------------------------------------------------------------------------

#[derive(Default)]
struct StoreState {
    rows: RefCell<HashMap<String, Value>>,
    loads: RefCell<Vec<String>>,
}

/// The persisted tier: rows in memory, every read recorded.
#[derive(Clone, Default)]
struct FakeStore(Rc<StoreState>);

impl FakeStore {
    fn put(&self, key: &str, ddl: &str) {
        self.0.rows.borrow_mut().insert(key.to_string(), encode_envelope(ddl, NOW));
    }

    fn loads(&self) -> usize {
        self.0.loads.borrow().len()
    }
}

impl DdlStore for FakeStore {
    fn load(&self, key: String) -> LocalBoxFuture<'static, Option<Value>> {
        let state = self.0.clone();
        Box::pin(async move {
            state.loads.borrow_mut().push(key.clone());
            state.rows.borrow().get(&key).cloned()
        })
    }

    fn save(&self, key: String, payload: Value) -> LocalBoxFuture<'static, ()> {
        let state = self.0.clone();
        Box::pin(async move {
            state.rows.borrow_mut().insert(key, payload);
        })
    }

    fn delete_prefix(&self, prefix: String) -> LocalBoxFuture<'static, ()> {
        let state = self.0.clone();
        Box::pin(async move {
            state.rows.borrow_mut().retain(|key, _| !key.starts_with(&prefix));
        })
    }

    fn now_ms(&self) -> i64 {
        NOW
    }
}

#[derive(Default)]
struct BackendState {
    calls: RefCell<Vec<ObjectDdlRequest>>,
    /// Every call fails with this message while it is set.
    fail: RefCell<Option<String>>,
    /// The next call waits for this gate.
    gate: RefCell<Option<oneshot::Receiver<()>>>,
}

/// Answers `CREATE TABLE <name> (id INTEGER, name TEXT)` (the word `name` marks a remote answer).
#[derive(Clone, Default)]
struct FakeBackend(Rc<BackendState>);

impl FakeBackend {
    fn calls(&self) -> usize {
        self.0.calls.borrow().len()
    }

    fn requests(&self) -> Vec<ObjectDdlRequest> {
        self.0.calls.borrow().clone()
    }

    fn fail_with(&self, message: Option<&str>) {
        *self.0.fail.borrow_mut() = message.map(str::to_string);
    }

    fn hold(&self) -> oneshot::Sender<()> {
        let (tx, rx) = oneshot::channel();
        *self.0.gate.borrow_mut() = Some(rx);
        tx
    }
}

impl DdlBackend for FakeBackend {
    fn display_ddl(&self, request: &ObjectDdlRequest) -> LocalBoxFuture<'static, Result<String, String>> {
        let state = self.0.clone();
        let request = request.clone();
        Box::pin(async move {
            state.calls.borrow_mut().push(request.clone());
            let gate = state.gate.borrow_mut().take();
            if let Some(gate) = gate {
                let _ = gate.await;
            }
            if let Some(message) = state.fail.borrow().clone() {
                return Err(message);
            }
            Ok(format!("CREATE TABLE {} (id INTEGER, name TEXT)", request.table_name))
        })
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
    store: FakeStore,
    backend: FakeBackend,
}

/// A workspace over the temp data dir `dir`: `c1` is SQLite on `dir/c1.db` (tables `users` and
/// `orders`), `v1` a VictoriaMetrics connection nothing opens. The View DDL hook is installed
/// (`ddl::install`) over a cache on the fake store and a fake backend.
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
    let metrics = config(json!({
        "id": "v1", "name": "Conn v1", "db_type": "victoriametrics", "host": "127.0.0.1", "port": 1,
        "username": "", "password": "",
    }));
    block(services.connections().upsert(sqlite)).expect("save c1");
    block(services.connections().upsert(metrics)).expect("save v1");
    let rt = services::runtime().unwrap();
    let settings = SettingsStore::open(services.storage.clone(), rt).expect("settings");
    let mut editor_settings = EditorSettingsView::load(&services.storage, rt);
    for (key, value) in editor {
        editor_settings.set_raw(key, value);
    }
    let store = FakeStore::default();
    let backend = FakeBackend::default();
    let (test_store, test_backend) = (store.clone(), backend.clone());
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        dbx_gpui::editor::init(cx);
        cx.set_global(services.clone());
        cx.set_global(settings);
        cx.set_global(editor_settings);
        cx.set_global(I18n::new(Locale::En));
        cx.set_global(TableMetaCache::new());
        let cache = DdlCache::new(Rc::new(test_store), cx.foreground_executor().clone());
        cx.set_global(cache);
        cx.set_global(DdlTestBackend(Rc::new(test_backend)));
        dbx_gpui::ddl::install(&services, cx);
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
    Harness { workspace, cx, store, backend }
}

fn tree_node(connection: &str, label: &str, node_type: NodeType) -> TreeNode {
    let mut node = TreeNode::new(&format!("{connection}:main:__tables:{label}"), label, node_type);
    node.connection_id = Some(connection.into());
    node.database = Some("main".into());
    node
}

fn table_node(name: &str) -> TreeNode {
    tree_node("c1", name, NodeType::Table)
}

fn users_request() -> ViewDdlRequest {
    ViewDdlRequest {
        connection_id: "c1".into(),
        database: "main".into(),
        schema: None,
        catalog: None,
        name: "users".into(),
        object_type: "TABLE".into(),
    }
}

/// The cache key of `users` as the dialog asks for it (`schema = database`, no object type).
fn users_key() -> String {
    ObjectDdlRequest {
        connection_id: "c1".into(),
        database: "main".into(),
        schema: "main".into(),
        table_name: "users".into(),
        object_type: None,
        catalog: None,
    }
    .cache_key()
}

impl Harness {
    /// What the sidebar emits for a menu row or the shortcut: the workspace's `on_object_action` runs it.
    fn emit(&mut self, action: ObjectAction, node: TreeNode, selection: Vec<TreeNode>) {
        let tree = self.cx.update(|_, cx| self.workspace.read(cx).sidebar_tree().clone());
        self.cx
            .update(|_, cx| tree.update(cx, |_, cx| cx.emit(SidebarEvent::ObjectAction { action, node, selection })));
        self.cx.run_until_parked();
    }

    /// The View DDL handler the hook holds, as the data header and the editor menu run it.
    fn open_dialog(&mut self, request: ViewDdlRequest) {
        let handler = self.cx.update(|_, cx| view_ddl_handler(cx)).expect("the hook is installed");
        let workspace = self.workspace.clone();
        self.cx.update(|window, cx| workspace.update(cx, |workspace, cx| handler(workspace, request, window, cx)));
        self.cx.run_until_parked();
    }

    fn try_dialog(&mut self) -> Option<Entity<DdlViewDialog>> {
        self.cx.update(|window, cx| {
            overlay::host(window, cx)
                .and_then(|host| host.read(cx).dialog().cloned())
                .and_then(|view| view.downcast::<DdlViewDialog>().ok())
        })
    }

    fn dialog(&mut self) -> Entity<DdlViewDialog> {
        self.try_dialog().expect("the View DDL dialog is open")
    }

    fn wait_ready(&mut self, dialog: &Entity<DdlViewDialog>) -> String {
        let probe = dialog.clone();
        wait_until(&mut self.cx, |cx| cx.update(|_, cx| matches!(probe.read(cx).state(), DdlViewState::Ready(_))));
        match self.cx.update(|_, cx| dialog.read(cx).state().clone()) {
            DdlViewState::Ready(text) => text,
            other => panic!("{other:?}"),
        }
    }

    fn state(&mut self, dialog: &Entity<DdlViewDialog>) -> DdlViewState {
        self.cx.update(|_, cx| dialog.read(cx).state().clone())
    }

    fn close(&mut self, dialog: &Entity<DdlViewDialog>) {
        let dialog = dialog.clone();
        self.cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.close(window, cx)));
        self.cx.run_until_parked();
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.cx.run_until_parked();
    }

    fn refresh_on_open(&mut self) -> bool {
        self.cx.update(|_, cx| cx.global::<EditorSettingsView>().refresh_ddl_on_open())
    }
}

// ---------------------------------------------------------------------------------------------
// The dialog
// ---------------------------------------------------------------------------------------------

/// `DVD:140-151`: the persisted snapshot serves the open unless `refreshDdlOnOpen` is on, which reads
/// the database (`force`: the snapshot is not read at all).
#[gpui_kit::test]
fn opens_from_cache_unless_refresh_on_open(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), vec![]);
    h.store.put(&users_key(), "CREATE TABLE users (id INTEGER)");

    h.open_dialog(users_request());
    let dialog = h.dialog();
    let text = h.wait_ready(&dialog);
    assert_eq!(h.store.loads(), 1, "one disk read");
    assert_eq!(h.backend.calls(), 0, "no backend call");
    assert!(text.contains("users") && !text.contains("name"), "{text}");
    h.close(&dialog);

    // On: the disk row is skipped and the backend answers.
    h.cx.update(|_, cx| {
        cx.update_global::<EditorSettingsView, _>(|view, _| view.set_raw("refreshDdlOnOpen", json!(true)))
    });
    h.open_dialog(users_request());
    let dialog = h.dialog();
    let text = h.wait_ready(&dialog);
    assert_eq!(h.backend.calls(), 1, "one backend call");
    assert_eq!(h.store.loads(), 1, "force does not read the snapshot");
    assert!(text.contains("name"), "{text}");
}

/// `DVD:288-331`, `:182-234`: the loading line, then the read-only editor with the formatted text; the
/// title is `DDL - users`.
#[gpui_kit::test]
fn loading_then_ready_shows_formatted_read_only_editor(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), vec![]);
    let gate = h.backend.hold();
    h.open_dialog(users_request());
    let dialog = h.dialog();
    assert_eq!(h.state(&dialog), DdlViewState::Loading);
    assert!(h.cx.debug_bounds("ddl-view-loading").is_some(), "the loading line");
    assert!(h.cx.update(|_, cx| dialog.read(cx).editor().is_none()));
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).title()), "DDL - users");

    let _ = gate.send(());
    let text = h.wait_ready(&dialog);
    let editor = h.cx.update(|_, cx| dialog.read(cx).editor().cloned()).expect("an editor once the DDL is in");
    assert!(h.cx.update(|_, cx| editor.read(cx).is_read_only()));
    assert_eq!(h.cx.update(|_, cx| editor.read(cx).text(cx)), text);
    assert!(text.to_lowercase().contains("create table"), "{text}");
    assert!(h.cx.debug_bounds("ddl-view-editor").is_some());
    assert!(h.cx.debug_bounds("ddl-view-loading").is_none());
}

/// `DVD:298-303`, `:272-275`: the message with Retry; Retry reloads with `force`.
#[gpui_kit::test]
fn error_shows_message_and_retry_forces_reload(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), vec![]);
    h.backend.fail_with(Some("connection refused"));
    h.open_dialog(users_request());
    let dialog = h.dialog();
    let probe = dialog.clone();
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| matches!(probe.read(cx).state(), DdlViewState::Failed(_))));
    assert_eq!(h.state(&dialog), DdlViewState::Failed("connection refused".into()));
    assert!(h.cx.debug_bounds("ddl-view-error").is_some());
    assert!(h.cx.update(|_, cx| dialog.read(cx).editor().is_none()));

    // A snapshot appeared meanwhile: a normal read would serve it, a forced one asks the backend.
    h.store.put(&users_key(), "CREATE TABLE users (id INTEGER)");
    h.backend.fail_with(None);
    let calls = h.backend.calls();
    h.click("ddl-view-retry");
    let text = h.wait_ready(&dialog);
    assert_eq!(h.backend.calls(), calls + 1, "Retry reads the database");
    assert!(text.contains("name"), "{text}");
}

/// `DVD:321`: Refresh reloads with `force` and is disabled while a load runs.
#[gpui_kit::test]
fn refresh_button_forces_and_is_disabled_while_loading(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), vec![]);
    let gate = h.backend.hold();
    h.open_dialog(users_request());
    let dialog = h.dialog();
    assert!(h.cx.update(|_, cx| dialog.read(cx).refresh_disabled()));
    h.click("ddl-view-refresh");
    assert_eq!(h.backend.calls(), 1, "a click while loading does nothing");

    let _ = gate.send(());
    h.wait_ready(&dialog);
    assert!(!h.cx.update(|_, cx| dialog.read(cx).refresh_disabled()));
    // The snapshot now holds an older text: Refresh bypasses it and the memory entry.
    h.store.put(&users_key(), "CREATE TABLE users (id INTEGER)");
    h.click("ddl-view-refresh");
    let text = h.wait_ready(&dialog);
    assert_eq!(h.backend.calls(), 2);
    assert!(text.contains("name"), "{text}");
}

/// `DVD:277-280`: the switch saves `refreshDdlOnOpen`; turning it on reloads from the database, turning
/// it off reloads nothing.
#[gpui_kit::test]
fn toggle_refresh_on_open_saves_setting_and_reloads_only_when_on(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), vec![]);
    h.open_dialog(users_request());
    let dialog = h.dialog();
    h.wait_ready(&dialog);
    assert!(!h.refresh_on_open());
    let calls = h.backend.calls();

    h.click("ddl-view-refresh-on-open");
    assert!(h.refresh_on_open());
    h.wait_ready(&dialog);
    assert_eq!(h.backend.calls(), calls + 1, "on: a forced reload");
    // The setting reaches the stored editor settings.
    let storage = h.cx.update(|_, cx| cx.global::<Services>().storage.clone());
    wait_until(&mut h.cx, |_| EditorSettingsView::load(&storage, services::runtime().unwrap()).refresh_ddl_on_open());

    h.click("ddl-view-refresh-on-open");
    assert!(!h.refresh_on_open());
    h.cx.run_until_parked();
    assert_eq!(h.backend.calls(), calls + 1, "off: no reload");
    assert!(matches!(h.state(&dialog), DdlViewState::Ready(_)));
}

/// `DVD:243-248`: Copy DDL writes the shown text to the clipboard and toasts `contextMenu.ddlCopied`.
#[gpui_kit::test]
fn copy_writes_clipboard_and_toasts(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), vec![]);
    h.open_dialog(users_request());
    let dialog = h.dialog();
    let text = h.wait_ready(&dialog);
    h.click("ddl-view-copy");
    let copied = h.cx.update(|_, cx| cx.read_from_clipboard()).and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some(text.as_str()));
    assert_eq!(h.cx.update(|_, cx| Toast::message(cx)).as_deref(), Some("DDL copied"));
}

/// `:disabled="!ddlContent"`: nothing to copy while loading or after an error.
#[gpui_kit::test]
fn copy_disabled_without_content(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), vec![]);
    let gate = h.backend.hold();
    h.open_dialog(users_request());
    let dialog = h.dialog();
    assert!(h.cx.update(|_, cx| dialog.read(cx).copy_disabled()));
    h.click("ddl-view-copy");
    assert!(h.cx.update(|_, cx| cx.read_from_clipboard()).is_none());
    assert!(h.cx.update(|_, cx| Toast::message(cx)).is_none());

    h.backend.fail_with(Some("boom"));
    let _ = gate.send(());
    let probe = dialog.clone();
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| matches!(probe.read(cx).state(), DdlViewState::Failed(_))));
    assert!(h.cx.update(|_, cx| dialog.read(cx).copy_disabled()), "an error has no text");
}

/// `DVD:213`: Mod+F opens the editor's find panel (the editor is focused once the DDL is in).
#[gpui_kit::test]
fn mod_f_opens_search(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), vec![]);
    h.open_dialog(users_request());
    let dialog = h.dialog();
    h.wait_ready(&dialog);
    let editor = h.cx.update(|_, cx| dialog.read(cx).editor().cloned()).expect("an editor");
    assert!(!h.cx.update(|_, cx| editor.read(cx).search_open()));
    h.cx.update(|window, cx| window.dispatch_action(Box::new(Search), cx));
    h.cx.run_until_parked();
    assert!(h.cx.update(|_, cx| editor.read(cx).search_open()));
}

/// Review B2: with a structure tab in front, the Mod+F keystroke in the dialog opens the dialog's
/// find panel; the structure editor's keystroke interceptor leaves keys alone while a dialog is open
/// (Vue: the dialog's handler runs first and `defaultPrevented` stops the editor's, `TSE:3830`).
#[gpui_kit::test]
fn mod_f_in_dialog_with_structure_tab_searches_dialog(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), vec![]);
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
    let structure =
        h.cx.update(|_, cx| workspace.read(cx).active_structure_editor(cx)).expect("a structure tab in front");

    h.open_dialog(users_request());
    let dialog = h.dialog();
    h.wait_ready(&dialog);
    let editor = h.cx.update(|_, cx| dialog.read(cx).editor().cloned()).expect("an editor");
    h.cx.update(|window, cx| {
        window.activate_window();
        window.focus(&editor.focus_handle(cx), cx);
    });
    h.cx.run_until_parked();
    assert!(!h.cx.update(|_, cx| editor.read(cx).search_open()));
    h.cx.simulate_keystrokes("cmd-f");
    h.cx.run_until_parked();
    assert!(h.cx.update(|_, cx| editor.read(cx).search_open()), "the dialog's find panel opened");
    assert_eq!(
        h.cx.update(|_, cx| structure.read(cx).search_focus_request()),
        None,
        "the structure search was not asked"
    );
    assert!(h.try_dialog().is_some(), "the dialog is still open");
}

/// Review A5 (`DVD:112-137`, `:325`): Refresh keeps `ddlContent`, so Copy DDL stays enabled while it
/// loads and after it fails, and copies the last DDL that landed.
#[gpui_kit::test]
fn copy_stays_enabled_during_refresh_and_after_failed_refresh(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), vec![]);
    h.open_dialog(users_request());
    let dialog = h.dialog();
    let text = h.wait_ready(&dialog);
    assert!(!text.is_empty());

    let gate = h.backend.hold();
    h.click("ddl-view-refresh");
    assert_eq!(h.state(&dialog), DdlViewState::Loading);
    assert!(!h.cx.update(|_, cx| dialog.read(cx).copy_disabled()), "Copy stays enabled while Refresh loads");

    h.backend.fail_with(Some("boom"));
    let _ = gate.send(());
    let probe = dialog.clone();
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| matches!(probe.read(cx).state(), DdlViewState::Failed(_))));
    assert!(!h.cx.update(|_, cx| dialog.read(cx).copy_disabled()), "and after it failed");
    h.click("ddl-view-copy");
    let copied = h.cx.update(|_, cx| cx.read_from_clipboard()).and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some(text.as_str()));

    // Retry clears it (`DVD:273`).
    let gate = h.backend.hold();
    h.click("ddl-view-retry");
    assert!(h.cx.update(|_, cx| dialog.read(cx).copy_disabled()), "Retry starts without a text");
    let _ = gate.send(());
}

/// `DVD:59-110`, `:143`: the header drags the dialog; a new open starts at zero.
#[gpui_kit::test]
fn drag_offset_resets_on_reopen(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), vec![]);
    h.open_dialog(users_request());
    let dialog = h.dialog();
    h.wait_ready(&dialog);
    let header = h.cx.debug_bounds("ddl-view-header").expect("the header");
    let start = header.center();
    let end = point(start.x + px(40.), start.y + px(20.));
    h.cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    h.cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
    h.cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    h.cx.run_until_parked();
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).drag_offset()), point(px(40.), px(20.)));

    h.close(&dialog);
    h.open_dialog(users_request());
    let reopened = h.dialog();
    assert_eq!(h.cx.update(|_, cx| reopened.read(cx).drag_offset()), point(px(0.), px(0.)));
}

// ---------------------------------------------------------------------------------------------
// The sidebar, the data header and the editor menu
// ---------------------------------------------------------------------------------------------

/// `openDdl` with one target (`RH:2134-2147`): the dialog, for the node's table.
#[gpui_kit::test]
fn sidebar_view_ddl_single_opens_dialog(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), vec![]);
    h.emit(ObjectAction::ViewDdl, table_node("users"), vec![table_node("users")]);
    let dialog = h.dialog();
    h.wait_ready(&dialog);
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).title()), "DDL - users");
    let requests = h.backend.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        (requests[0].table_name.as_str(), requests[0].schema.as_str(), requests[0].object_type.is_none()),
        ("users", "main", true)
    );
}

/// `openDdl` with several targets (`RH:2134-2147`): one `DDL - a, b` query tab, no dialog.
#[gpui_kit::test]
fn sidebar_view_ddl_multi_opens_one_tab(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), vec![]);
    let (users, orders) = (table_node("users"), table_node("orders"));
    h.emit(ObjectAction::ViewDdl, users.clone(), vec![users, orders]);
    let workspace = h.workspace.clone();
    wait_until(&mut h.cx, |cx| {
        cx.update(|_, cx| {
            workspace
                .read(cx)
                .tab_store()
                .read(cx)
                .tabs()
                .iter()
                .any(|tab| tab.mode == TabMode::Query && tab.title == "DDL - users, orders")
        })
    });
    let titles: Vec<String> = h
        .cx
        .update(|_, cx| workspace.read(cx).tab_store().read(cx).tabs().iter().map(|tab| tab.title.clone()).collect());
    assert_eq!(titles.iter().filter(|title| title.starts_with("DDL - ")).count(), 1, "{titles:?}");
    assert!(h.try_dialog().is_none(), "several targets open no dialog");
    assert_eq!(h.backend.calls(), 0, "the tab reads the DDL itself");
}

/// `RH:2134`: VictoriaMetrics has no DDL.
#[gpui_kit::test]
fn victoriametrics_view_ddl_does_nothing(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), vec![]);
    let node = tree_node("v1", "up", NodeType::Table);
    h.emit(ObjectAction::ViewDdl, node.clone(), vec![node]);
    assert!(h.try_dialog().is_none());
    assert_eq!(h.backend.calls(), 0);
    let workspace = h.workspace.clone();
    let tabs = h.cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tabs().len());
    assert_eq!(tabs, 0);
}

/// `CT:2027-2037`, `:2342`: the shortcut's event on a view row opens the dialog for the view (object type
/// `VIEW`, `tableDdlObjectTypeForSidebarNode`). The key itself is `sidebar/view/tests_menu.rs`.
#[gpui_kit::test]
fn view_ddl_shortcut_on_selected_view_opens_dialog(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), vec![]);
    let view = tree_node("c1", "active_users", NodeType::View);
    h.emit(ObjectAction::ViewDdl, view.clone(), vec![view]);
    let dialog = h.dialog();
    h.wait_ready(&dialog);
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).title()), "DDL - active_users");
    let requests = h.backend.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].object_type, Some(dbx_core::types::ObjectSourceKind::View));
    // Something that is not a table or view asks for nothing.
    let database = tree_node("c1", "main", NodeType::Database);
    h.close(&dialog);
    h.emit(ObjectAction::ViewDdl, database, Vec::new());
    assert!(h.try_dialog().is_none());
}

/// P3.4's View DDL button, drawn disabled until a hook exists, now opens the dialog for its table.
#[gpui_kit::test]
fn data_header_view_ddl_uses_hook(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), vec![]);
    let workspace = h.workspace.clone();
    h.cx.update(|window, cx| {
        workspace
            .update(cx, |workspace, cx| workspace.open_table_data(table_node("users"), OpenMode::NewTab, window, cx))
    });
    let surface = h.cx.update(|_, cx| workspace.read(cx).active_data_surface(cx)).expect("the data tab is in front");
    let loaded = surface.clone();
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| loaded.read(cx).grid().is_some()));
    // The header measures itself over a few frames.
    for _ in 0..3 {
        h.cx.simulate_resize(size(px(1280.), px(800.)));
        h.cx.run_until_parked();
    }
    h.click("data-header-view-ddl");
    let dialog = h.dialog();
    h.wait_ready(&dialog);
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).title()), "DDL - users");
}

/// The editor menu's View DDL on a view (`App.vue:2527-2532`): the object type `VIEW` reaches the cache
/// request. The menu event itself maps through `editor_ddl_request` (`object_actions/structure.rs`).
#[gpui_kit::test]
fn editor_menu_view_ddl_opens_dialog_for_view(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), vec![]);
    let mut request = users_request();
    request.name = "active_users".into();
    request.object_type = "VIEW".into();
    request.schema = Some("main".into());
    h.open_dialog(request);
    let dialog = h.dialog();
    h.wait_ready(&dialog);
    let requests = h.backend.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].object_type, Some(dbx_core::types::ObjectSourceKind::View));
    assert_eq!(requests[0].table_name, "active_users");
}
