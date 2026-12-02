//! The single object actions end to end in the workspace (P3.2 Task 1): the confirm, the guarded run
//! on a fake runner, and the follow-ups on the tabs and the tree. The tree is scripted (a SQLite
//! connection `c1` with `users`, `orders` and the view `v_users`); the data tabs load from a real
//! SQLite file.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

use dbx_core::db::{ObjectSource, ObjectSourceKind};
use dbx_core::db_admin_sql::{build_duplicate_table_structure_sql, DuplicateTableStructureSqlOptions};
use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use futures::future::{self, BoxFuture, LocalBoxFuture};
use futures::FutureExt as _;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use serde_json::json;

use super::duplicate::TestMetadataSource;
use super::rename::TestObjectSource;
use super::TestObjectRunner;
use crate::connection_dialog::modal_queue::active_view;
use crate::connection_dialog::modal_queue::test_support::click;
use crate::connection_dialog::overlay;
use crate::data_transfer::backend::{TransferBackend, TransferTestBackend};
use crate::data_transfer::dialog::DataTransferDialog;
use crate::data_transfer::test_support::ScriptedBackend;
use crate::i18n::t_args;
use crate::objects::clipboard::{ClipboardContext, PasteTableMode, TableClipboardEntry};
use crate::objects::dialogs::name_prompt::NamePromptDialog;
use crate::objects::dialogs::paste::PasteTableDialog;
use crate::objects::dialogs::rename::RenameDialog;
use crate::objects::duplicate::TableMetadataSource;
use crate::objects::rename::RenamePreview;
use crate::objects::sidebar::{ActionOrigin, ObjectAction};
use crate::query::guarded::tests::{Call, FakeRunner};
use crate::query::guards::ReadOnlyUnlocks;
use crate::query::query_surface::tests::wait_until;
use crate::services;
use crate::sidebar::actions::KeyInput;
use crate::sidebar::menus::MenuAction;
use crate::sidebar::node::{NodeType, TreeNode};
use crate::sidebar::pins::pin_key;
use crate::sidebar::view::{SelectModifiers, SidebarBackend, SidebarTree};
use crate::table_data::open_policy::OpenMode;
use crate::table_data::TableDataSurface;
use crate::widgets::danger_confirm::DangerConfirmDialog;
use crate::workspace::title_bar::Toast;
use crate::workspace::transfer_flow::LastTransferDialog;
use crate::workspace::Workspace;

const USERS: &str = "c1:main:__tables:users";
const ORDERS: &str = "c1:main:__tables:orders";
const VIEW: &str = "c1:main:__views:v_users";

#[derive(Default)]
struct Script {
    loads: RefCell<HashMap<String, Vec<TreeNode>>>,
    load_calls: RefCell<Vec<String>>,
    failing: RefCell<HashSet<String>>,
    pin_saves: RefCell<Vec<Vec<String>>>,
}

struct Backend(Rc<Script>);

impl SidebarBackend for Backend {
    fn connect(&self, config: ConnectionConfig) -> BoxFuture<'static, Result<String, String>> {
        Box::pin(async move { Ok(config.id) })
    }

    fn disconnect(&self, _: String) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn load_children(
        &self,
        _: ConnectionConfig,
        node: TreeNode,
    ) -> BoxFuture<'static, Result<Option<Vec<TreeNode>>, String>> {
        self.0.load_calls.borrow_mut().push(node.id.clone());
        if self.0.failing.borrow().contains(&node.id) {
            return Box::pin(async { Err("metadata unavailable".to_string()) });
        }
        let rows = self.0.loads.borrow().get(&node.id).cloned();
        Box::pin(async move { Ok(rows) })
    }

    fn save_pinned(&self, ids: Vec<String>) -> BoxFuture<'static, Result<(), String>> {
        self.0.pin_saves.borrow_mut().push(ids);
        Box::pin(async { Ok(()) })
    }
}

fn sqlite(file: &Path, production: bool) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "c1", "name": "Local", "db_type": "sqlite", "host": file.to_string_lossy(), "port": 0,
        "username": "", "password": "", "is_production": production,
    }))
    .expect("sqlite config")
}

fn postgres(production: bool) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "c2", "name": "Pg", "db_type": "postgres", "host": "127.0.0.1", "port": 5432,
        "username": "u", "password": "", "database": "app", "is_production": production,
    }))
    .expect("postgres config")
}

/// Task 3: the native MySQL connection of the AUTO_INCREMENT tests.
fn mysql() -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "c3", "name": "My", "db_type": "mysql", "host": "127.0.0.1", "port": 3306,
        "username": "u", "password": "", "database": "shop",
    }))
    .expect("mysql config")
}

/// Task 3: the ClickHouse connection whose empty is an asynchronous mutation.
fn clickhouse() -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "c4", "name": "Ch", "db_type": "clickhouse", "host": "127.0.0.1", "port": 8123,
        "username": "default", "password": "", "database": "default",
    }))
    .expect("clickhouse config")
}

/// Task 4: the VictoriaMetrics connection whose Duplicate Structure does nothing.
fn victoriametrics() -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "c5", "name": "Vm", "db_type": "victoriametrics", "host": "127.0.0.1", "port": 8428,
        "username": "", "password": "",
    }))
    .expect("victoriametrics config")
}

/// Task 7: the Dameng connection whose create entry makes a connection-level schema.
fn dameng() -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "c6", "name": "Dm", "db_type": "dameng", "host": "127.0.0.1", "port": 5236,
        "username": "SYSDBA", "password": "",
    }))
    .expect("dameng config")
}

fn row(id: &str, label: &str, node_type: NodeType) -> TreeNode {
    let mut node = TreeNode::new(id, label, node_type);
    node.connection_id = Some("c1".into());
    node.database = Some("main".into());
    node
}

fn table(id: &str, label: &str) -> TreeNode {
    let mut node = row(id, label, NodeType::Table);
    node.table_name = Some(label.into());
    node
}

struct H {
    workspace: Entity<Workspace>,
    tree: Entity<SidebarTree>,
    cx: VisualTestContext,
    fake: Rc<FakeRunner>,
    script: Rc<Script>,
    toasts: Rc<RefCell<Vec<String>>>,
    _dir: tempfile::TempDir,
}

fn harness(cx: &mut TestAppContext, production: bool) -> H {
    let dir = tempfile::tempdir().expect("temp dir");
    let file = dir.path().join("c1.db");
    rusqlite::Connection::open(&file)
        .unwrap()
        .execute_batch(
            "CREATE TABLE users(id integer primary key, name text); CREATE TABLE orders(id integer primary key); \
             CREATE VIEW v_users AS SELECT * FROM users; INSERT INTO users VALUES (1, 'a'); INSERT INTO orders VALUES (1);",
        )
        .unwrap();
    let configs =
        vec![sqlite(&file, production), postgres(production), mysql(), clickhouse(), victoriametrics(), dameng()];
    let (workspace, mut cx) = crate::workspace::tests::setup(cx, &dir, |services| {
        let rt = services::runtime().unwrap();
        for config in configs {
            rt.block_on(services.connections().upsert(config)).unwrap();
        }
    });
    let tree = cx.update(|_, cx| workspace.read(cx).sidebar_tree().clone());
    wait_until(&mut cx, |cx| cx.update(|_, cx| tree.read(cx).node("c1").is_some()));
    let fake = Rc::new(FakeRunner::default());
    let script = Rc::new(Script::default());
    {
        let mut loads = script.loads.borrow_mut();
        loads.insert("c1".into(), vec![row("c1:main", "main", NodeType::Database)]);
        loads.insert(
            "c1:main".into(),
            vec![
                row("c1:main:__tables", "tree.tables", NodeType::GroupTables),
                row("c1:main:__views", "tree.views", NodeType::GroupViews),
            ],
        );
        loads.insert("c1:main:__tables".into(), vec![table(USERS, "users"), table(ORDERS, "orders")]);
        loads.insert("c1:main:__views".into(), vec![row(VIEW, "v_users", NodeType::View)]);
    }
    let toasts: Rc<RefCell<Vec<String>>> = Rc::default();
    let sink = toasts.clone();
    let (runner, backend) = (fake.clone(), Rc::new(Backend(script.clone())));
    cx.update(|window, cx| {
        window.activate_window();
        ReadOnlyUnlocks::install(cx);
        cx.set_global(TestObjectRunner(runner));
        tree.update(cx, |tree, _| tree.set_backend(backend));
        cx.observe_global::<Toast>(move |cx| {
            if let Some(message) = Toast::message(cx) {
                let message = message.to_string();
                if sink.borrow().last() != Some(&message) {
                    sink.borrow_mut().push(message);
                }
            }
        })
        .detach();
    });
    let mut h = H { workspace, tree, cx, fake, script, toasts, _dir: dir };
    for id in ["c1", "c1:main", "c1:main:__tables", "c1:main:__views"] {
        let tree = h.tree.clone();
        h.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.toggle(id, cx)));
        h.cx.run_until_parked();
    }
    assert!(h.node(VIEW).is_some(), "the scripted tree is open");
    // Only the toasts of the action under test count.
    h.toasts.borrow_mut().clear();
    h
}

impl H {
    fn node(&mut self, id: &str) -> Option<TreeNode> {
        let tree = self.tree.clone();
        self.cx.update(|_, cx| tree.read(cx).node(id).cloned())
    }

    fn text(&mut self, key: &str, args: &[(&str, &str)]) -> String {
        self.cx.update(|_, cx| t_args(cx, key, args).to_string())
    }

    /// A data tab of `id`, loaded.
    fn open_data(&mut self, id: &str) -> Entity<TableDataSurface> {
        let node = self.node(id).expect("table row");
        let workspace = self.workspace.clone();
        self.cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.open_table_data(node, OpenMode::NewTab, window, cx))
        });
        let surface = self.cx.update(|_, cx| workspace.read(cx).active_data_surface(cx)).expect("a data tab in front");
        let settled = surface.clone();
        wait_until(&mut self.cx, |cx| cx.update(|_, cx| !settled.read(cx).is_loading()));
        surface
    }

    fn data_tables(&mut self) -> Vec<String> {
        let workspace = self.workspace.clone();
        self.cx.update(|_, cx| {
            workspace
                .read(cx)
                .data_surfaces(cx)
                .into_iter()
                .map(|(_, s)| s.read(cx).target().table_name.clone())
                .collect()
        })
    }

    fn act(&mut self, action: ObjectAction, id: &str) {
        let node = self.node(id).unwrap_or_else(|| TreeNode::new(id, id, NodeType::Table));
        self.act_on(action, node);
    }

    fn act_on(&mut self, action: ObjectAction, node: TreeNode) {
        let workspace = self.workspace.clone();
        self.cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.on_object_action(action, node.clone(), vec![node], ActionOrigin::Sidebar, window, cx)
            })
        });
        self.cx.run_until_parked();
        assert!(self.cx.debug_bounds("object-confirm").is_some(), "the confirm is open");
    }

    fn confirm(&mut self) {
        click(&mut self.cx, "object-confirm-confirm");
        self.cx.run_until_parked();
    }

    fn toasts(&self) -> Vec<String> {
        self.toasts.borrow().clone()
    }

    fn load_calls(&self) -> Vec<String> {
        self.script.load_calls.borrow().clone()
    }

    fn executed(&self) -> Vec<String> {
        self.fake
            .calls()
            .into_iter()
            .filter_map(|call| match call {
                Call::Execute { sql, .. } | Call::Script { sql, .. } | Call::Multi { sql, .. } => Some(sql),
                Call::Cancel(_) => None,
            })
            .collect()
    }

    fn last_pins(&self) -> Vec<String> {
        self.script.pin_saves.borrow().last().cloned().unwrap_or_default()
    }

    fn pin(&mut self, id: &str) -> String {
        let tree = self.tree.clone();
        let key = pin_key(&self.node(id).unwrap());
        self.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.toggle_pin(id, cx)));
        self.cx.run_until_parked();
        assert!(self.last_pins().contains(&key), "pinned");
        key
    }
}

/// `confirmDropTable` (`TM:463-470`): the success toast, the table's tab closes (not another table's),
/// the row goes, and nothing reloads.
#[gpui_kit::test]
fn drop_table_closes_tabs_removes_node_and_toasts(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    h.open_data(USERS);
    h.open_data(ORDERS);
    assert_eq!(h.data_tables(), ["users", "orders"]);
    let loads_before = h.load_calls().len();

    h.act(ObjectAction::DropTable, USERS);
    h.confirm();
    let executed = h.executed();
    assert_eq!(executed.len(), 1, "{executed:?}");
    assert!(executed[0].contains("DROP TABLE") && executed[0].contains("users"), "{executed:?}");
    let success = h.text("contextMenu.dropTableSuccess", &[("name", "users")]);
    assert!(h.toasts().contains(&success), "{:?}", h.toasts());
    assert_eq!(h.data_tables(), ["orders"], "only the dropped table's tab closes");
    assert!(h.node(USERS).is_none(), "the row is gone");
    assert!(h.node(ORDERS).is_some());
    assert_eq!(h.load_calls().len(), loads_before, "no refresh");
    assert!(h.cx.debug_bounds("object-confirm").is_none());
}

/// `confirmDropObject` (`RH:3236-3250`): the pin goes, then the parent list reloads.
#[gpui_kit::test]
fn drop_view_refreshes_parent_and_removes_pin(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let key = h.pin(VIEW);
    let loads_before = h.load_calls().len();

    h.act(ObjectAction::DropObject, VIEW);
    h.confirm();
    assert!(h.executed().first().is_some_and(|sql| sql.contains("DROP VIEW")), "{:?}", h.executed());
    let success = h.text("contextMenu.dropViewSuccess", &[("name", "v_users")]);
    assert_eq!(h.toasts().last(), Some(&success));
    assert!(!h.last_pins().contains(&key), "the pin is removed and saved");
    let reloaded = h.load_calls()[loads_before..].to_vec();
    assert_eq!(reloaded.first().map(String::as_str), Some("c1:main"), "the database row reloads: {reloaded:?}");
    // The scripted reload still lists the view (the fake runner dropped nothing).
    assert!(h.node(VIEW).is_some());
}

/// `RH:3243-3249`: the DROP succeeded but the reload failed: the row is removed and the failure shows.
#[gpui_kit::test]
fn drop_object_refresh_failure_removes_node_and_toasts(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    h.script.failing.borrow_mut().insert("c1:main".into());
    h.act(ObjectAction::DropObject, VIEW);
    h.confirm();
    assert!(h.node(VIEW).is_none(), "removed after the failed refresh");
    let failed = h.text("contextMenu.objectDropRefreshFailed", &[("message", "metadata unavailable")]);
    assert_eq!(h.toasts().last(), Some(&failed), "{:?}", h.toasts());
}

/// `RH:3252`: a drop object failure is always `tableOperationFailed`, a timeout included; there is
/// no hand-off for it.
#[gpui_kit::test]
fn drop_object_timeout_uses_table_operation_failed(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    h.fake.answer_execute(Err("Query timed out after 30s".into()));
    h.act(ObjectAction::DropObject, VIEW);
    h.confirm();
    let failed = h.text("contextMenu.tableOperationFailed", &[("message", "Query timed out after 30s")]);
    assert_eq!(h.toasts().last(), Some(&failed), "{:?}", h.toasts());
    let timed_out =
        h.text("contextMenu.tableOperationTimedOut", &[("name", "v_users"), ("message", "Query timed out after 30s")]);
    assert!(!h.toasts().contains(&timed_out));
    assert!(h.node(VIEW).is_some(), "no follow-up");
    assert!(!h.cx.update(|_, cx| crate::objects::handoff::danger_slot_busy(cx)));
}

/// `confirmTruncateTable` (`TM:507-520`): only the truncated table's data tabs reload.
#[gpui_kit::test]
fn truncate_refreshes_matching_data_tabs_only(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let users = h.open_data(USERS);
    let orders = h.open_data(ORDERS);
    let generation = |h: &mut H, surface: &Entity<TableDataSurface>| {
        let surface = surface.clone();
        h.cx.update(|_, cx| surface.read(cx).load_generation())
    };
    let (users_before, orders_before) = (generation(&mut h, &users), generation(&mut h, &orders));
    let loads_before = h.load_calls().len();

    h.act(ObjectAction::Truncate, USERS);
    h.confirm();
    let success = h.text("contextMenu.truncateTableSuccess", &[("name", "users")]);
    assert!(h.toasts().contains(&success), "{:?}", h.toasts());
    assert!(generation(&mut h, &users) > users_before, "the users tab reloads");
    assert_eq!(generation(&mut h, &orders), orders_before, "the orders tab does not");
    assert_eq!(h.data_tables(), ["users", "orders"], "no tab closes");
    assert!(h.node(USERS).is_some());
    assert_eq!(h.load_calls().len(), loads_before, "the tree does not reload");
}

/// `confirmVacuumTable` (`TM:214-233`): a success toast and nothing else.
#[gpui_kit::test]
fn vacuum_success_toasts_and_has_no_follow_up(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let mut node = TreeNode::new("c2:app:public:__tables:users", "users", NodeType::Table);
    node.connection_id = Some("c2".into());
    node.database = Some("app".into());
    node.schema = Some("public".into());
    let loads_before = h.load_calls().len();
    h.act_on(ObjectAction::Vacuum, node);
    h.confirm();
    assert!(h.executed().first().is_some_and(|sql| sql.starts_with("VACUUM")), "{:?}", h.executed());
    let success = h.text("contextMenu.vacuumTableSuccess", &[("name", "users")]);
    assert_eq!(h.toasts().last(), Some(&success), "{:?}", h.toasts());
    assert_eq!(h.load_calls().len(), loads_before);
    assert!(h.cx.debug_bounds("object-confirm").is_none());
}

/// R15: a refused production prompt runs nothing: no toast, the pin stays, nothing reloads.
#[gpui_kit::test]
fn declined_guard_runs_no_follow_up(cx: &mut TestAppContext) {
    let mut h = harness(cx, true);
    let key = h.pin(VIEW);
    let (loads_before, pins_before) = (h.load_calls().len(), h.script.pin_saves.borrow().len());

    h.act(ObjectAction::DropObject, VIEW);
    h.confirm();
    assert!(h.cx.debug_bounds("object-confirm").is_none(), "a drop object closes on Confirm");
    assert!(h.cx.debug_bounds("prompt-surface").is_some(), "the production prompt asks");
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("prompt-surface").is_none());
    assert!(h.executed().is_empty());
    assert!(h.toasts().is_empty(), "{:?}", h.toasts());
    assert!(h.last_pins().contains(&key), "the pin stays");
    assert_eq!(h.script.pin_saves.borrow().len(), pins_before);
    assert_eq!(h.load_calls().len(), loads_before, "no refresh");
    assert!(h.node(VIEW).is_some());
}

/// The workspace receives the sidebar's event (`SidebarEvent::ObjectAction`).
#[gpui_kit::test]
fn sidebar_event_opens_the_confirm(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let node = h.node(USERS).unwrap();
    let tree = h.tree.clone();
    h.cx.update(|_, cx| {
        tree.update(cx, |_, cx| {
            cx.emit(crate::sidebar::view::SidebarEvent::ObjectAction {
                action: ObjectAction::Empty,
                node: node.clone(),
                selection: vec![node],
            })
        })
    });
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("object-confirm").is_some());
    assert!(h.cx.debug_bounds("object-confirm-cancel-running").is_none(), "Cancel Query shows only while running");
}

// ---------------------------------------------------------------------------------------------
// Rename (P3.2 Task 2)

const PEOPLE: &str = "c1:main:__tables:people";

impl H {
    /// Opens the rename dialog on `node`.
    fn open_rename(&mut self, node: TreeNode) -> Entity<RenameDialog> {
        let workspace = self.workspace.clone();
        self.cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.on_object_action(
                    ObjectAction::Rename,
                    node.clone(),
                    vec![node],
                    ActionOrigin::Sidebar,
                    window,
                    cx,
                )
            })
        });
        self.cx.run_until_parked();
        assert!(self.cx.debug_bounds("rename-dialog").is_some(), "the rename dialog is open");
        self.rename_dialog()
    }

    fn rename_dialog(&mut self) -> Entity<RenameDialog> {
        self.cx.update(|window, cx| {
            overlay::host(window, cx)
                .and_then(|host| host.read(cx).dialog().cloned())
                .and_then(|view| view.downcast::<RenameDialog>().ok())
                .expect("a rename dialog in the dialog layer")
        })
    }

    fn type_name(&mut self, dialog: &Entity<RenameDialog>, text: &str) {
        let dialog = dialog.clone();
        self.cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.set_name(text, window, cx)));
        self.cx.run_until_parked();
    }

    fn confirm_rename(&mut self) {
        click(&mut self.cx, "rename-confirm");
        self.cx.run_until_parked();
    }
}

/// `confirmRenameObject` (`RH:3185-3224`): the SQL runs once, the toast shows, the dialog closes, the
/// parent list reloads and the pin moves to the new name.
#[gpui_kit::test]
fn rename_table_success_refreshes_and_replaces_pin(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let old_key = h.pin(USERS);
    // The reload after the rename lists the new name.
    h.script
        .loads
        .borrow_mut()
        .insert("c1:main:__tables".into(), vec![table(PEOPLE, "people"), table(ORDERS, "orders")]);
    let loads_before = h.load_calls().len();

    let node = h.node(USERS).unwrap();
    let dialog = h.open_rename(node);
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).name(cx)), "users", "seeded with the label");
    h.type_name(&dialog, "people");
    assert!(h.cx.debug_bounds("rename-preview").is_some(), "the SQL preview shows");
    h.confirm_rename();

    let executed = h.executed();
    assert_eq!(executed.len(), 1, "{executed:?}");
    assert!(executed[0].contains("RENAME") && executed[0].contains("people"), "{executed:?}");
    let success = h.text("contextMenu.renameObjectSuccess", &[("oldName", "users"), ("newName", "people")]);
    assert_eq!(h.toasts().last(), Some(&success), "{:?}", h.toasts());
    assert!(h.cx.debug_bounds("rename-dialog").is_none(), "the dialog closes");
    let reloaded = h.load_calls()[loads_before..].to_vec();
    assert_eq!(reloaded.first().map(String::as_str), Some("c1:main"), "the list reloads: {reloaded:?}");
    let new_key = pin_key(&h.node(PEOPLE).expect("the renamed row is listed"));
    let pins = h.last_pins();
    assert!(pins.contains(&new_key) && !pins.contains(&old_key), "the pin moved: {pins:?}");
}

/// The routine is recreated from its source: one guarded run per statement, in order (`RH:3201-3215`).
#[gpui_kit::test]
fn source_backed_rename_runs_each_statement_guarded(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let asked: Rc<RefCell<Vec<(String, String, String)>>> = Rc::default();
    let sink = asked.clone();
    h.cx.update(|_, cx| {
        cx.set_global(TestObjectSource(Rc::new(move |database, schema, name| {
            sink.borrow_mut().push((database.into(), schema.into(), name.into()));
            Ok(ObjectSource {
                name: name.into(),
                object_type: ObjectSourceKind::Procedure,
                schema: Some(schema.into()),
                source: "CREATE OR REPLACE PROCEDURE \"public\".\"refresh_cache\"(mode text)\nLANGUAGE SQL\nAS $$ SELECT 1 $$;"
                    .into(),
                editable: None,
            })
        })));
    });
    let mut node = TreeNode::new("c2:app:public:__procedures:refresh_cache", "refresh_cache", NodeType::Procedure);
    node.connection_id = Some("c2".into());
    node.database = Some("app".into());
    node.schema = Some("public".into());

    let dialog = h.open_rename(node);
    h.type_name(&dialog, "refresh_cache_v2");
    let preview = h.cx.update(|_, cx| dialog.read(cx).preview().clone());
    assert_eq!(
        preview,
        RenamePreview::SourceBacked("-- Recreate PROCEDURE from source, then drop the original object.".into())
    );
    h.confirm_rename();

    assert_eq!(*asked.borrow(), [("app".to_string(), "public".to_string(), "refresh_cache".to_string())]);
    let executed = h.executed();
    assert_eq!(executed.len(), 2, "{executed:?}");
    assert!(executed[0].starts_with("CREATE") && executed[0].contains("refresh_cache_v2"), "{executed:?}");
    assert!(executed[1].starts_with("DROP PROCEDURE") && executed[1].contains("refresh_cache"), "{executed:?}");
    let success =
        h.text("contextMenu.renameObjectSuccess", &[("oldName", "refresh_cache"), ("newName", "refresh_cache_v2")]);
    assert_eq!(h.toasts().last(), Some(&success), "{:?}", h.toasts());
    assert!(h.cx.debug_bounds("rename-dialog").is_none());
}

/// A failed statement shows inline; the dialog stays, no toast, no reload; the user can try again.
#[gpui_kit::test]
fn rename_failure_keeps_dialog_with_error(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    h.fake.answer_execute(Err("relation \"people\" already exists".into()));
    let loads_before = h.load_calls().len();
    let node = h.node(USERS).unwrap();
    let dialog = h.open_rename(node);
    h.type_name(&dialog, "people");
    h.confirm_rename();

    assert_eq!(h.executed().len(), 1);
    assert!(h.cx.debug_bounds("rename-dialog").is_some(), "the dialog stays open");
    assert!(h.cx.debug_bounds("rename-error").is_some(), "the error shows inline");
    assert_eq!(
        h.cx.update(|_, cx| dialog.read(cx).error().map(str::to_string)),
        Some("relation \"people\" already exists".to_string())
    );
    assert!(h.toasts().is_empty(), "{:?}", h.toasts());
    assert_eq!(h.load_calls().len(), loads_before, "no reload");
    assert!(h.cx.update(|_, cx| !dialog.read(cx).is_confirm_disabled(cx)), "Rename can be pressed again");

    // The retry clears the error first and succeeds.
    h.confirm_rename();
    assert_eq!(h.executed().len(), 2);
    assert!(h.cx.debug_bounds("rename-dialog").is_none());
}

/// R15: a refused production prompt runs nothing: no toast, no follow-up, and the dialog stays.
#[gpui_kit::test]
fn declined_guard_keeps_dialog_without_toast(cx: &mut TestAppContext) {
    let mut h = harness(cx, true);
    let key = h.pin(USERS);
    let (loads_before, pins_before) = (h.load_calls().len(), h.script.pin_saves.borrow().len());
    let node = h.node(USERS).unwrap();
    let dialog = h.open_rename(node);
    h.type_name(&dialog, "people");
    h.confirm_rename();
    assert!(h.cx.debug_bounds("prompt-surface").is_some(), "the production prompt asks");
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();

    assert!(h.cx.debug_bounds("prompt-surface").is_none());
    assert!(h.executed().is_empty());
    assert!(h.toasts().is_empty(), "{:?}", h.toasts());
    assert!(h.cx.debug_bounds("rename-dialog").is_some(), "the dialog stays open");
    assert!(h.cx.debug_bounds("rename-error").is_none(), "a refusal is not an error");
    assert!(h.cx.update(|_, cx| !dialog.read(cx).is_confirm_disabled(cx)), "not busy any more");
    assert!(h.last_pins().contains(&key), "the pin stays");
    assert_eq!(h.script.pin_saves.borrow().len(), pins_before);
    assert_eq!(h.load_calls().len(), loads_before, "no refresh");
}

// ---------------------------------------------------------------------------------------------
// Batch drop, truncate, empty and AUTO_INCREMENT (P3.2 Task 3)

/// A node of `connection` that the scripted tree does not list (the batch runs on what it is given).
fn node_on(connection: &str, database: &str, schema: Option<&str>, label: &str, node_type: NodeType) -> TreeNode {
    let is_table = node_type == NodeType::Table;
    let mut node = TreeNode::new(format!("{connection}:{database}:{label}"), label, node_type);
    node.connection_id = Some(connection.into());
    node.database = Some(database.into());
    node.schema = schema.map(str::to_string);
    if is_table {
        node.table_name = Some(label.into());
    }
    node
}

impl H {
    /// Runs `action` on the first of `nodes` with all of them selected (visible order), and checks
    /// that the dialog opened.
    fn act_batch(&mut self, action: ObjectAction, nodes: Vec<TreeNode>) {
        let workspace = self.workspace.clone();
        let node = nodes[0].clone();
        self.cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.on_object_action(action, node, nodes, ActionOrigin::Sidebar, window, cx)
            })
        });
        self.cx.run_until_parked();
        assert!(self.cx.debug_bounds("object-confirm").is_some(), "the batch dialog is open");
    }

    fn tree_nodes(&mut self, ids: &[&str]) -> Vec<TreeNode> {
        ids.iter().map(|id| self.node(id).expect("listed row")).collect()
    }

    /// The danger dialog in the dialog layer.
    fn object_dialog(&mut self) -> Entity<DangerConfirmDialog> {
        self.cx.update(|window, cx| {
            overlay::host(window, cx)
                .and_then(|host| host.read(cx).dialog().cloned())
                .and_then(|view| view.downcast::<DangerConfirmDialog>().ok())
                .expect("a danger dialog in the dialog layer")
        })
    }

    fn object_dialog_sql(&mut self) -> String {
        let dialog = self.object_dialog();
        self.cx.update(|_, cx| dialog.read(cx).preview().head.clone())
    }

    /// The SQL the guard prompt (prompt layer) shows.
    fn prompt_sql(&mut self) -> String {
        self.cx
            .update(|_, cx| active_view::<DangerConfirmDialog>(cx).map(|dialog| dialog.read(cx).preview().head.clone()))
            .expect("a guard prompt")
    }

    fn confirm_prompt(&mut self) {
        click(&mut self.cx, "danger-confirm-confirm");
        self.cx.run_until_parked();
    }

    fn multis(&self) -> Vec<String> {
        self.fake
            .calls()
            .into_iter()
            .filter_map(|call| match call {
                Call::Multi { sql, .. } => Some(sql),
                _ => None,
            })
            .collect()
    }
}

/// R4: the sidebar batch drop keeps the selection order (`RH:3344-3351`); no FK sort.
#[gpui_kit::test]
fn sidebar_batch_drop_keeps_selection_order(cx: &mut TestAppContext) {
    use futures::FutureExt as _;
    let mut h = harness(cx, false);
    let nodes = h.tree_nodes(&[ORDERS, USERS]);
    let workspace = h.workspace.clone();
    let input = nodes.clone();
    let ordered = h.cx.update(|_, cx| {
        workspace.update(cx, |workspace, cx| workspace.order_batch_drop_targets(&ActionOrigin::Sidebar, input, cx))
    });
    let ordered = ordered.now_or_never().expect("ready at once");
    assert_eq!(ordered.iter().map(|node| node.id.as_str()).collect::<Vec<_>>(), [ORDERS, USERS]);

    // The preview follows the same order.
    h.act_batch(ObjectAction::BatchDrop, nodes);
    let sql = h.object_dialog_sql();
    let (orders, users) = (sql.find("orders").expect(&sql), sql.find("users").expect(&sql));
    assert!(orders < users, "{sql}");
    assert_eq!(sql.lines().count(), 2, "one statement per line: {sql}");
}

/// `RH:3340-3375`: the table batch asks the guard once, on the statements joined with `;\n`, then runs
/// them as one batch.
#[gpui_kit::test]
fn batch_drop_tables_guards_once_with_joined_sql(cx: &mut TestAppContext) {
    let mut h = harness(cx, true);
    let nodes = h.tree_nodes(&[USERS, ORDERS]);
    h.act_batch(ObjectAction::BatchDrop, nodes);
    let title = h.text("contextMenu.confirmBatchDropTitle", &[("count", "2")]);
    let dialog = h.object_dialog();
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).title_text(cx).to_string()), title);
    let preview = h.object_dialog_sql();
    h.confirm();
    assert!(h.cx.debug_bounds("object-confirm").is_none(), "a sidebar batch dialog closes on Confirm (CT:1931)");

    assert!(h.cx.debug_bounds("prompt-surface").is_some(), "the production prompt asks");
    let joined = preview.replace('\n', ";\n");
    assert_eq!(h.prompt_sql(), joined, "the guard reviews the whole batch");
    assert!(h.executed().is_empty(), "nothing runs before the answer");
    h.confirm_prompt();

    assert!(h.cx.debug_bounds("prompt-surface").is_none(), "one prompt only");
    assert_eq!(h.multis(), [joined.clone()], "one batch");
    assert_eq!(h.executed(), [joined], "no statement runs on its own");
    let success = h.text("contextMenu.batchDropSuccess", &[("count", "2")]);
    assert_eq!(h.toasts().last(), Some(&success), "{:?}", h.toasts());
    assert!(h.node(USERS).is_none() && h.node(ORDERS).is_none(), "both rows are gone");
}

/// Review Focus 1 and 2: the batch reports `users` dropped and `orders` failed: only the `users` tab
/// closes and only its row goes, then the failure shows; no success toast.
#[gpui_kit::test]
fn batch_drop_closes_only_succeeded_targets(cx: &mut TestAppContext) {
    use crate::objects::batch::StatementOutcome;
    use crate::query::guarded::tests::MultiAnswer;
    let mut h = harness(cx, false);
    h.open_data(USERS);
    h.open_data(ORDERS);
    h.fake.answer_multi(MultiAnswer {
        progress: Vec::new(),
        outcome: Ok(vec![
            StatementOutcome { statement_index: Some(0), execution_error: false, message: None },
            StatementOutcome { statement_index: Some(1), execution_error: true, message: Some("locked".into()) },
        ]),
    });
    let nodes = h.tree_nodes(&[USERS, ORDERS]);
    h.act_batch(ObjectAction::BatchDrop, nodes);
    h.confirm();

    assert_eq!(h.multis().len(), 1);
    assert_eq!(h.data_tables(), ["orders"], "only the dropped table's tab closes");
    assert!(h.node(USERS).is_none(), "the dropped row goes");
    assert!(h.node(ORDERS).is_some(), "the failed row stays");
    let failed = h.text("contextMenu.tableOperationFailed", &[("message", "locked")]);
    assert_eq!(h.toasts().last(), Some(&failed), "{:?}", h.toasts());
    let success = h.text("contextMenu.batchDropSuccess", &[("count", "1")]);
    assert!(!h.toasts().contains(&success), "no success toast after a partial failure");
}

/// `RH:3376-3401`: views drop one by one, each row goes at once, then the list reloads; a failed reload
/// shows `objectDropRefreshFailed` after the success toast.
#[gpui_kit::test]
fn batch_drop_mixed_objects_refresh_failure_toasts(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let view = h.node(VIEW).unwrap();
    let other = node_on("c1", "main", None, "v_orders", NodeType::View);
    h.script.failing.borrow_mut().insert("c1:main".into());
    h.act_batch(ObjectAction::BatchDrop, vec![view, other]);
    h.confirm();

    let executed = h.executed();
    assert_eq!(executed.len(), 2, "one guarded run per object: {executed:?}");
    assert!(executed[0].contains("DROP VIEW") && executed[0].contains("v_users"), "{executed:?}");
    assert!(executed[1].contains("v_orders"), "{executed:?}");
    assert!(h.multis().is_empty());
    assert!(h.node(VIEW).is_none(), "removed at once");
    let success = h.text("contextMenu.batchDropSuccess", &[("count", "2")]);
    let refresh = h.text("contextMenu.objectDropRefreshFailed", &[("message", "metadata unavailable")]);
    let toasts = h.toasts();
    // The tree's own load failure may toast in between (Task 1 concern 3).
    assert_eq!(toasts.first(), Some(&success), "{toasts:?}");
    assert_eq!(toasts.last(), Some(&refresh), "{toasts:?}");
}

/// R15: the first table's production prompt is refused, the second one runs; the toast counts only
/// the table that was truncated.
#[gpui_kit::test]
fn batch_truncate_counts_only_executed_targets(cx: &mut TestAppContext) {
    let mut h = harness(cx, true);
    let users = node_on("c2", "app", Some("public"), "users", NodeType::Table);
    let orders = node_on("c2", "app", Some("public"), "orders", NodeType::Table);
    h.act_batch(ObjectAction::BatchTruncate, vec![users, orders]);
    let title = h.text("contextMenu.confirmBatchTruncateTitle", &[("count", "2")]);
    let dialog = h.object_dialog();
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).title_text(cx).to_string()), title);
    assert!(h.cx.debug_bounds("danger-check-cascade").is_some(), "PostgreSQL offers CASCADE");
    h.confirm();

    assert!(h.prompt_sql().contains("users"));
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(h.prompt_sql().contains("orders"), "the loop goes on after a refusal");
    h.confirm_prompt();

    let executed = h.executed();
    assert_eq!(executed.len(), 1, "{executed:?}");
    assert!(executed[0].starts_with("TRUNCATE") && executed[0].contains("orders"), "{executed:?}");
    let success = h.text("contextMenu.batchTruncateSuccess", &[("count", "1")]);
    assert_eq!(h.toasts(), [success]);
}

/// `RH:3431,3445-3446`: emptying ClickHouse tables is an asynchronous mutation: "submitted".
#[gpui_kit::test]
fn batch_empty_clickhouse_toasts_submitted(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let events = node_on("c4", "default", None, "events", NodeType::Table);
    let logs = node_on("c4", "default", None, "logs", NodeType::Table);
    h.act_batch(ObjectAction::BatchEmpty, vec![events, logs]);
    let sql = h.object_dialog_sql();
    assert_eq!(sql.lines().count(), 2, "{sql}");
    assert!(sql.contains("DELETE WHERE 1 = 1"), "{sql}");
    h.confirm();

    assert_eq!(h.executed().len(), 2);
    let submitted = h.text("contextMenu.batchEmptySubmitted", &[("count", "2")]);
    assert_eq!(h.toasts(), [submitted]);
}

/// `TM:137-174`, `RH:4824-4846`: the value seeds as `1`, an edit rebuilds the preview (an invalid value
/// shows none), and the confirmed value runs verbatim, the largest u64 included.
#[gpui_kit::test]
fn auto_increment_value_change_rebuilds_preview(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let orders = node_on("c3", "shop", None, "orders", NodeType::Table);
    h.act_batch(ObjectAction::AutoIncrement, vec![orders]);
    let dialog = h.object_dialog();
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).text_value().to_string()), "1");
    assert_eq!(h.object_dialog_sql(), "ALTER TABLE `shop`.`orders` AUTO_INCREMENT = 1;");
    assert!(h.cx.debug_bounds("danger-text-input").is_some());
    let hint = h.text("contextMenu.mysqlAutoIncrementNonemptyHint", &[]);
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).details_text().map(str::to_string)), Some(hint));

    let type_value = |h: &mut H, text: &str| {
        let dialog = dialog.clone();
        let text = text.to_string();
        h.cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.set_text_value(&text, window, cx)));
        h.cx.run_until_parked();
    };
    type_value(&mut h, "abc");
    assert_eq!(h.object_dialog_sql(), "", "an invalid value shows no SQL");
    type_value(&mut h, "18446744073709551615");
    assert_eq!(h.object_dialog_sql(), "ALTER TABLE `shop`.`orders` AUTO_INCREMENT = 18446744073709551615;");
    h.confirm();

    assert_eq!(h.executed(), ["ALTER TABLE `shop`.`orders` AUTO_INCREMENT = 18446744073709551615;"]);
    let success =
        h.text("contextMenu.mysqlAutoIncrementSuccess", &[("name", "orders"), ("value", "18446744073709551615")]);
    assert_eq!(h.toasts(), [success]);
    assert!(h.cx.debug_bounds("object-confirm").is_none());
}

/// `RH:2958-2959`: one table fails: the partial toast with both counts; the other still ran.
#[gpui_kit::test]
fn batch_auto_increment_partial_fail_toast(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let orders = node_on("c3", "shop", None, "orders", NodeType::Table);
    let items = node_on("c3", "shop", None, "items", NodeType::Table);
    h.fake.answer_execute(Ok(1));
    h.fake.answer_execute(Err("ALTER command denied".into()));
    h.act_batch(ObjectAction::BatchAutoIncrement, vec![orders, items]);
    let title = h.text("contextMenu.batchMysqlAutoIncrementTitle", &[("count", "2")]);
    let dialog = h.object_dialog();
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).title_text(cx).to_string()), title);
    assert_eq!(
        h.object_dialog_sql(),
        "ALTER TABLE `shop`.`orders` AUTO_INCREMENT = 1;\nALTER TABLE `shop`.`items` AUTO_INCREMENT = 1;"
    );
    h.confirm();

    assert_eq!(h.executed().len(), 2, "the loop goes on after a failure");
    let partial = h.text("contextMenu.batchMysqlAutoIncrementPartialFail", &[("success", "1"), ("failed", "1")]);
    assert_eq!(h.toasts(), [partial]);
}

// ---------------------------------------------------------------------------------------------
// Duplicate Structure (P3.2 Task 4)

/// The source metadata of the duplicate tests: the generic path loads none, so every call is counted
/// and fails.
#[derive(Default)]
struct NoMetadata(RefCell<usize>);

impl NoMetadata {
    fn fail<T: 'static>(&self) -> LocalBoxFuture<'static, Result<T, String>> {
        *self.0.borrow_mut() += 1;
        future::ready(Err("no metadata in this test".to_string())).boxed_local()
    }
}

impl TableMetadataSource for NoMetadata {
    fn columns(&self, _: &str, _: &str) -> LocalBoxFuture<'static, Result<Vec<dbx_core::db::ColumnInfo>, String>> {
        self.fail()
    }

    fn indexes(&self, _: &str, _: &str) -> LocalBoxFuture<'static, Result<Vec<dbx_core::db::IndexInfo>, String>> {
        self.fail()
    }

    fn foreign_keys(
        &self,
        _: &str,
        _: &str,
    ) -> LocalBoxFuture<'static, Result<Vec<dbx_core::db::ForeignKeyInfo>, String>> {
        self.fail()
    }

    fn triggers(&self, _: &str, _: &str) -> LocalBoxFuture<'static, Result<Vec<dbx_core::db::TriggerInfo>, String>> {
        self.fail()
    }

    fn table_comment(&self, _: &str, _: &str) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        self.fail()
    }
}

impl H {
    /// Installs the metadata seam (no connection is made) and returns its call counter.
    fn no_metadata(&mut self) -> Rc<NoMetadata> {
        let metadata = Rc::new(NoMetadata::default());
        let source: Rc<dyn TableMetadataSource> = metadata.clone();
        self.cx.update(|_, cx| cx.set_global(TestMetadataSource(source)));
        metadata
    }

    /// Runs Duplicate Structure on `node`; the name dialog, when one opened.
    fn open_duplicate(&mut self, node: TreeNode) -> Option<Entity<NamePromptDialog>> {
        let workspace = self.workspace.clone();
        self.cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.on_object_action(
                    ObjectAction::DuplicateStructure,
                    node.clone(),
                    vec![node],
                    ActionOrigin::Sidebar,
                    window,
                    cx,
                )
            })
        });
        self.cx.run_until_parked();
        self.cx.update(|window, cx| {
            overlay::host(window, cx)
                .and_then(|host| host.read(cx).dialog().cloned())
                .and_then(|view| view.downcast::<NamePromptDialog>().ok())
        })
    }

    fn confirm_duplicate(&mut self) {
        click(&mut self.cx, "name-prompt-confirm");
        self.cx.run_until_parked();
    }
}

/// `confirmDuplicateStructure` (`RH:4296-4326`): the dialog seeds `<label>_copy` and closes on Confirm;
/// a one-statement copy runs on the query path, a copy with a `COMMENT ON TABLE` runs as a script; the
/// success toast shows, then the parent list reloads.
#[gpui_kit::test]
fn duplicate_runs_plan_as_script_when_required_and_refreshes(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let metadata = h.no_metadata();
    let loads_before = h.load_calls().len();

    // SQLite: no comment statement, so the query path with the tree node's timeout.
    let users = h.node(USERS).unwrap();
    let dialog = h.open_duplicate(users).expect("the name dialog opens");
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).name(cx)), "users_copy", "seeded with <label>_copy");
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).spec().title_key), "contextMenu.duplicateNameTitle");
    h.confirm_duplicate();
    assert!(h.cx.debug_bounds("name-prompt-dialog").is_none(), "the dialog closes on Confirm");

    let expected = build_duplicate_table_structure_sql(DuplicateTableStructureSqlOptions {
        database_type: Some(DatabaseType::Sqlite),
        schema: None,
        source_name: "users".into(),
        target_name: "users_copy".into(),
        table_comment: None,
        column_comments: Vec::new(),
        identifier_quote: None,
    });
    let calls = h.fake.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    match &calls[0] {
        Call::Execute { target, sql, timeout_secs, .. } => {
            assert_eq!(sql, &expected);
            assert_eq!((target.connection_id.as_str(), target.database.as_str()), ("c1", "main"));
            assert!(timeout_secs.is_some(), "the query path carries the timeout");
        }
        other => panic!("expected the query path: {other:?}"),
    }
    let success = h.text("contextMenu.duplicateStructureSuccess", &[("name", "users_copy")]);
    assert_eq!(h.toasts().last(), Some(&success), "{:?}", h.toasts());
    let reloaded = h.load_calls()[loads_before..].to_vec();
    assert_eq!(reloaded.first().map(String::as_str), Some("c1:main"), "the list reloads: {reloaded:?}");

    // Postgres with a table comment: `COMMENT ON TABLE` follows, so the whole plan runs as a script.
    let mut orders = node_on("c2", "app", Some("public"), "orders", NodeType::Table);
    orders.comment = Some("orders".into());
    h.open_duplicate(orders).expect("the name dialog opens");
    h.confirm_duplicate();
    let calls = h.fake.calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    match &calls[1] {
        Call::Script { target, sql } => {
            assert!(sql.contains("orders_copy") && sql.contains("INCLUDING ALL"), "{sql}");
            assert!(sql.contains(";\nCOMMENT ON TABLE"), "{sql}");
            assert_eq!(target.database, "app");
            assert_eq!(target.schema.as_deref(), Some("public"));
        }
        other => panic!("expected a script: {other:?}"),
    }
    let success = h.text("contextMenu.duplicateStructureSuccess", &[("name", "orders_copy")]);
    assert_eq!(h.toasts().last(), Some(&success));
    assert_eq!(*metadata.0.borrow(), 0, "the generic path loads no metadata");
}

/// `RH:4323-4325`: a failed run toasts `tableOperationFailed {message}` and reloads nothing.
#[gpui_kit::test]
fn duplicate_failure_toasts_table_operation_failed(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    h.no_metadata();
    h.fake.answer_execute(Err("table \"users_copy\" already exists".into()));
    let loads_before = h.load_calls().len();
    let users = h.node(USERS).unwrap();
    h.open_duplicate(users).expect("the name dialog opens");
    h.confirm_duplicate();

    assert_eq!(h.executed().len(), 1);
    let failed = h.text("contextMenu.tableOperationFailed", &[("message", "table \"users_copy\" already exists")]);
    assert_eq!(h.toasts(), [failed]);
    assert_eq!(h.load_calls().len(), loads_before, "no reload");
    assert!(h.cx.debug_bounds("name-prompt-dialog").is_none(), "the dialog closed before the run");
}

/// `RH:4286`: VictoriaMetrics opens nothing and runs nothing.
#[gpui_kit::test]
fn victoriametrics_duplicate_does_nothing(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    h.no_metadata();
    let metric = node_on("c5", "default", None, "cpu", NodeType::Table);
    assert!(h.open_duplicate(metric).is_none(), "no dialog");
    assert!(h.cx.debug_bounds("name-prompt-dialog").is_none());
    assert!(h.fake.calls().is_empty());
    assert!(h.toasts().is_empty(), "{:?}", h.toasts());
}

/// R15: a refused production prompt runs nothing: no toast, no reload.
#[gpui_kit::test]
fn duplicate_declined_guard_runs_nothing(cx: &mut TestAppContext) {
    let mut h = harness(cx, true);
    h.no_metadata();
    let loads_before = h.load_calls().len();
    let users = h.node(USERS).unwrap();
    h.open_duplicate(users).expect("the name dialog opens");
    h.confirm_duplicate();
    assert!(h.cx.debug_bounds("prompt-surface").is_some(), "the production prompt asks");
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();

    assert!(h.cx.debug_bounds("prompt-surface").is_none());
    assert!(h.executed().is_empty());
    assert!(h.toasts().is_empty(), "{:?}", h.toasts());
    assert_eq!(h.load_calls().len(), loads_before, "no reload");
}

// ---------------------------------------------------------------------------------------------
// Paste Table (P3.2 Task 5)

/// The copied tables' columns (`id`, `name`) for the data copy; every other metadata call fails.
#[derive(Default)]
struct PasteMetadata(RefCell<Vec<String>>);

impl TableMetadataSource for PasteMetadata {
    fn columns(
        &self,
        schema: &str,
        table: &str,
    ) -> LocalBoxFuture<'static, Result<Vec<dbx_core::db::ColumnInfo>, String>> {
        self.0.borrow_mut().push(format!("{schema}.{table}"));
        let column = |name: &str| dbx_core::db::ColumnInfo {
            name: name.into(),
            data_type: "integer".into(),
            ..Default::default()
        };
        future::ready(Ok(vec![column("id"), column("name")])).boxed_local()
    }

    fn indexes(&self, _: &str, _: &str) -> LocalBoxFuture<'static, Result<Vec<dbx_core::db::IndexInfo>, String>> {
        future::ready(Err("no metadata in this test".to_string())).boxed_local()
    }

    fn foreign_keys(
        &self,
        _: &str,
        _: &str,
    ) -> LocalBoxFuture<'static, Result<Vec<dbx_core::db::ForeignKeyInfo>, String>> {
        future::ready(Err("no metadata in this test".to_string())).boxed_local()
    }

    fn triggers(&self, _: &str, _: &str) -> LocalBoxFuture<'static, Result<Vec<dbx_core::db::TriggerInfo>, String>> {
        future::ready(Err("no metadata in this test".to_string())).boxed_local()
    }

    fn table_comment(&self, _: &str, _: &str) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        future::ready(Err("no metadata in this test".to_string())).boxed_local()
    }
}

fn copied_table(connection: &str, database: &str, schema: Option<&str>, table: &str) -> TableClipboardEntry {
    TableClipboardEntry {
        context: ClipboardContext {
            connection_id: connection.into(),
            database: database.into(),
            schema: schema.map(str::to_string),
        },
        table_name: table.into(),
        table_comment: None,
    }
}

impl H {
    /// Installs the metadata seam (no connection is made).
    fn paste_metadata(&mut self) -> Rc<PasteMetadata> {
        let metadata = Rc::new(PasteMetadata::default());
        let source: Rc<dyn TableMetadataSource> = metadata.clone();
        self.cx.update(|_, cx| cx.set_global(TestMetadataSource(source)));
        metadata
    }

    /// Copies SQLite tables of `c1/main` (as Copy Table records them); the copy's generation.
    fn copy_tables(&mut self, tables: &[&str]) -> u64 {
        let entries: Vec<TableClipboardEntry> =
            tables.iter().map(|table| copied_table("c1", "main", Some("main"), table)).collect();
        let tree = self.tree.clone();
        self.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.set_table_clipboard(entries, cx)));
        self.table_clipboard().expect("copied").0
    }

    fn table_clipboard(&mut self) -> Option<(u64, Vec<TableClipboardEntry>)> {
        let tree = self.tree.clone();
        self.cx.update(|_, cx| tree.read(cx).table_clipboard())
    }

    /// Runs Paste Table on `node`; the dialog, when one opened.
    fn open_paste(&mut self, node: TreeNode) -> Option<Entity<PasteTableDialog>> {
        let workspace = self.workspace.clone();
        self.cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.on_object_action(
                    ObjectAction::PasteTable,
                    node.clone(),
                    vec![node],
                    ActionOrigin::Sidebar,
                    window,
                    cx,
                )
            })
        });
        self.cx.run_until_parked();
        self.cx.update(|window, cx| {
            overlay::host(window, cx)
                .and_then(|host| host.read(cx).dialog().cloned())
                .and_then(|view| view.downcast::<PasteTableDialog>().ok())
        })
    }

    fn confirm_paste(&mut self) {
        click(&mut self.cx, "paste-table-confirm");
        self.cx.run_until_parked();
    }
}

/// Review Focus 4 (`RH:4331`, `:4434-4436`): a successful paste clears the clipboard only when it is
/// still the copy the paste started with; a table copied while the paste ran survives.
#[gpui_kit::test]
fn clipboard_cleared_only_if_unchanged(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let metadata = h.paste_metadata();
    let first = h.copy_tables(&["users"]);
    let users = h.node(USERS).unwrap();
    let dialog = h.open_paste(users).expect("the paste dialog opens");
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).target_names(cx)), ["users_copy"], "seeded <name>_copy");
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).mode()), PasteTableMode::StructureAndData, "SQLite copies rows");

    let structure = h.fake.answer_execute_later();
    h.confirm_paste();
    assert!(h.cx.debug_bounds("paste-table-dialog").is_none(), "the dialog closes first");
    // While the structure runs the user copies another table.
    let second = h.copy_tables(&["orders"]);
    assert!(second > first);
    structure.send(Ok(1)).expect("the run waits");
    h.cx.run_until_parked();

    let executed = h.executed();
    assert_eq!(executed.len(), 2, "structure, then data: {executed:?}");
    assert!(executed[0].contains("users_copy"), "{executed:?}");
    assert_eq!(
        executed[1],
        "INSERT INTO \"main\".\"users_copy\" (\"id\", \"name\") SELECT \"id\", \"name\" FROM \"main\".\"users\";"
    );
    assert_eq!(*metadata.0.borrow(), ["main.users"], "the data copy loads the source's columns");
    let success = h.text("contextMenu.batchPasteSuccess", &[("count", "1")]);
    assert_eq!(h.toasts().last(), Some(&success), "{:?}", h.toasts());
    let (generation, entries) = h.table_clipboard().expect("the newer copy survives");
    assert_eq!(generation, second);
    assert_eq!(entries[0].table_name, "orders");

    // Without a copy meanwhile, the paste clears the clipboard.
    let orders = h.node(ORDERS).unwrap();
    h.open_paste(orders).expect("the paste dialog opens");
    h.confirm_paste();
    assert_eq!(h.executed().len(), 4);
    assert!(h.table_clipboard().is_none(), "cleared after a full success");
}

/// What a transfer dialog opened by the hand-off holds: source, selected tables, target.
type TransferState = ((String, String, String), Vec<String>, (String, String, String));

impl H {
    /// Answers the Data Transfer dialog's loaders (`c2` Pg `app`/`public`, `c1` SQLite `main`).
    fn transfer_backend(&mut self) -> Rc<ScriptedBackend> {
        let backend = Rc::new(ScriptedBackend::default());
        backend.set_databases("c2", &["app"]);
        backend.set_databases("c1", &["main"]);
        backend.set_schemas("c2", "app", &["public"]);
        backend.set_tables("c2", "app", "public", &["users", "orders"]);
        let shared: Rc<dyn TransferBackend> = backend.clone();
        self.cx.update(|_, cx| cx.set_global(TransferTestBackend(shared)));
        backend
    }

    /// The Data Transfer dialog the last open created.
    fn transfer_dialog(&mut self) -> Option<Entity<DataTransferDialog>> {
        self.cx.update(|_, cx| cx.try_global::<LastTransferDialog>().and_then(|last| last.0.upgrade()))
    }

    fn transfer_state(&mut self, dialog: &Entity<DataTransferDialog>) -> TransferState {
        self.cx.update(|_, cx| {
            let form = dialog.read(cx).form();
            let side = |side: &crate::data_transfer::model::TransferSide| {
                (side.connection_id.clone(), side.database_name(), side.schema.clone())
            };
            (side(&form.source), form.selected_tables(), side(&form.target))
        })
    }

    /// Mod+V on `id`: whether the tree took the key.
    fn mod_v(&mut self, id: &str) -> bool {
        let tree = self.tree.clone();
        let handled = self.cx.update(|_, cx| {
            tree.update(cx, |tree, cx| {
                tree.select(id, SelectModifiers::default(), cx);
                tree.handle_key(&KeyInput { meta: true, ..KeyInput::new("v") }, cx)
            })
        });
        self.cx.run_until_parked();
        handled
    }
}

/// Review Focus 5 (`RH:1266-1283`, `RH:4453-4456`): Paste Table over a clipboard from another
/// connection opens the Data Transfer dialog on the copied tables and runs no SQL; the clipboard stays.
#[gpui_kit::test]
fn cross_context_paste_opens_transfer_and_runs_no_sql(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    h.paste_metadata();
    let backend = h.transfer_backend();
    let tree = h.tree.clone();
    let entries = vec![copied_table("c2", "app", Some("public"), "orders")];
    h.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.set_table_clipboard(entries, cx)));
    let copied = h.table_clipboard().expect("copied");

    let users = h.node(USERS).unwrap();
    assert!(h.open_paste(users).is_none(), "no paste dialog");
    let dialog = h.transfer_dialog().expect("the transfer dialog opens");
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| dialog.read(cx).form().selected_tables() == ["orders".to_string()]));
    let ((source, source_database, source_schema), tables, (target, target_database, _)) = h.transfer_state(&dialog);
    assert_eq!((source.as_str(), source_database.as_str(), source_schema.as_str()), ("c2", "app", "public"));
    assert_eq!(tables, ["orders"]);
    assert_eq!((target.as_str(), target_database.as_str()), ("c1", "main"));
    assert!(h.cx.debug_bounds("transfer-dialog").is_some(), "drawn on the dialog layer");
    assert!(h.fake.calls().is_empty(), "no SQL ran: {:?}", h.fake.calls());
    assert_eq!(backend.start_count(), 0);
    assert!(h.toasts().is_empty(), "{:?}", h.toasts());
    assert_eq!(h.table_clipboard(), Some(copied), "the clipboard is kept");
}

/// `RH:1314` / `RH:4453` (replaces P3.2's `cross_context_paste_runs_nothing`): Mod+V takes the key and
/// opens the transfer; the menu row is enabled and hands off the same prefill.
#[gpui_kit::test]
fn mod_v_on_cross_context_target_opens_transfer(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    h.paste_metadata();
    h.transfer_backend();
    let tree = h.tree.clone();
    let entries = vec![copied_table("c2", "app", Some("public"), "users")];
    h.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.set_table_clipboard(entries, cx)));

    assert!(h.mod_v(USERS), "Mod+V is taken");
    let dialog = h.transfer_dialog().expect("the transfer dialog opens");
    let (source, _, target) = h.transfer_state(&dialog);
    assert_eq!((source.0.as_str(), source.1.as_str()), ("c2", "app"));
    assert_eq!((target.0.as_str(), target.1.as_str()), ("c1", "main"));
    assert!(h.toasts().is_empty(), "no noTableToPaste toast: {:?}", h.toasts());
    assert!(h.cx.debug_bounds("paste-table-dialog").is_none());
    assert!(h.fake.calls().is_empty());

    let menu = h.cx.update(|_, cx| tree.read(cx).menu_entries(USERS, cx));
    let paste = menu.iter().find(|entry| entry.key.text_key() == "contextMenu.pasteTable").expect("the row shows");
    assert_eq!(paste.action, MenuAction::TransferTreeClipboard);
    assert!(paste.is_enabled());
    assert!(h.table_clipboard().is_some(), "the clipboard is untouched");
}

/// `RH:6345-6347`: the Tables folder's Paste Table is enabled for a transfer and opens it.
#[gpui_kit::test]
fn folder_paste_row_enabled_for_transfer(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    h.transfer_backend();
    let tree = h.tree.clone();
    let entries = vec![copied_table("c2", "app", Some("public"), "users")];
    h.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.set_table_clipboard(entries, cx)));
    let folder = "c1:main:__tables";
    let menu = h.cx.update(|_, cx| tree.read(cx).menu_entries(folder, cx));
    let paste = menu.iter().find(|entry| entry.key.text_key() == "contextMenu.pasteTable").expect("the row shows");
    assert_eq!(paste.action, MenuAction::TransferTreeClipboard);
    assert!(paste.is_enabled());
    // Mod+V on the folder row takes the same hand-off.
    assert!(h.mod_v(folder));
    assert!(h.transfer_dialog().is_some(), "the folder row opens the transfer");
}

/// The Paste dialog stays the answer for a copy from the target's own context.
#[gpui_kit::test]
fn same_context_paste_still_opens_paste_dialog(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    h.paste_metadata();
    h.transfer_backend();
    h.copy_tables(&["users"]);
    let orders = h.node(ORDERS).unwrap();
    assert!(h.open_paste(orders).is_some(), "the paste dialog opens");
    assert!(h.transfer_dialog().is_none(), "no transfer");
}

/// `RH:4438-4440`: one toast with the counts, a newline, then the first error; the clipboard stays.
#[gpui_kit::test]
fn partial_failure_toast_has_count_and_first_error(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    h.paste_metadata();
    let generation = h.copy_tables(&["users", "orders"]);
    let users = h.node(USERS).unwrap();
    let dialog = h.open_paste(users).expect("the paste dialog opens");
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).target_names(cx)), ["users_copy", "orders_copy"]);
    click(&mut h.cx, "paste-mode-structure-only");
    h.fake.answer_execute(Err("table users_copy already exists".into()));
    h.confirm_paste();

    assert_eq!(h.executed().len(), 2, "the loop goes on after a failure");
    // `translateBackendError(t, firstError)` (`RH:4439`).
    let message = h.cx.update(|_, cx| {
        let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
        crate::i18n::backend_errors::translate_backend_error(&translate, "table users_copy already exists")
    });
    let expected = format!(
        "{}\n{}",
        h.text("contextMenu.batchPastePartialFail", &[("success", "1"), ("failed", "1")]),
        h.text("contextMenu.tableOperationFailed", &[("message", &message)]),
    );
    assert_eq!(h.toasts().last(), Some(&expected), "{:?}", h.toasts());
    assert_eq!(h.table_clipboard().map(|(g, _)| g), Some(generation), "a failed paste keeps the clipboard");
}

/// `RH:4422-4430`: a refused guard after a table was created toasts `pasteTableCancelledAfterPartial`;
/// refused before anything ran it shows nothing. Both keep the clipboard (Review Focus 4).
#[gpui_kit::test]
fn cancelled_after_partial_toast_only_when_mutated(cx: &mut TestAppContext) {
    let mut h = harness(cx, true);
    h.paste_metadata();
    let generation = h.copy_tables(&["users", "orders"]);
    let users = h.node(USERS).unwrap();
    h.open_paste(users.clone()).expect("the paste dialog opens");
    click(&mut h.cx, "paste-mode-structure-only");
    h.confirm_paste();
    assert!(h.prompt_sql().contains("users_copy"));
    h.confirm_prompt();
    assert!(h.prompt_sql().contains("orders_copy"), "the next table asks");
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();

    assert_eq!(h.executed().len(), 1);
    let partial = h.text("contextMenu.pasteTableCancelledAfterPartial", &[]);
    assert_eq!(h.toasts(), [partial]);
    assert_eq!(h.table_clipboard().map(|(g, _)| g), Some(generation), "a refused guard keeps the clipboard");

    // Refused at once: nothing ran, nothing shows.
    h.toasts.borrow_mut().clear();
    h.open_paste(users).expect("the paste dialog opens");
    click(&mut h.cx, "paste-mode-structure-only");
    h.confirm_paste();
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert_eq!(h.executed().len(), 1);
    assert!(h.toasts().is_empty(), "{:?}", h.toasts());
    assert_eq!(h.table_clipboard().map(|(g, _)| g), Some(generation));
}

// ---------------------------------------------------------------------------------------------
// Task 6: table-child drops

const USERS_COL: &str = "c1:main:__tables:users:col_name";
const USERS_IDX_A: &str = "c1:main:__tables:users:idx_a";
const USERS_IDX_B: &str = "c1:main:__tables:users:idx_b";

fn child_row(id: &str, label: &str, node_type: NodeType) -> TreeNode {
    let mut node = row(id, label, node_type);
    node.table_name = Some("users".into());
    node
}

impl H {
    /// The `users` table opened, with a column and two indexes under it.
    fn with_children(&mut self) {
        self.script.loads.borrow_mut().insert(
            USERS.into(),
            vec![
                child_row(USERS_COL, "name (text)", NodeType::Column),
                child_row(USERS_IDX_A, "idx_a (a, b)", NodeType::Index),
                child_row(USERS_IDX_B, "idx_b (b)", NodeType::Index),
            ],
        );
        let tree = self.tree.clone();
        self.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.toggle(USERS, cx)));
        self.cx.run_until_parked();
        assert!(self.node(USERS_COL).is_some(), "the children are loaded");
        self.toasts.borrow_mut().clear();
    }
}

/// `confirmDropTableChildObject` (`RH:3256-3271`): the success toast names the child, only its row goes
/// and nothing reloads.
#[gpui_kit::test]
fn drop_column_removes_node_and_toasts(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    h.with_children();
    let loads_before = h.load_calls().len();

    h.act(ObjectAction::DropTableChild, USERS_COL);
    h.confirm();
    let executed = h.executed();
    assert_eq!(executed.len(), 1, "{executed:?}");
    assert!(executed[0].contains("DROP COLUMN") && executed[0].contains("name"), "{executed:?}");
    let success = h.text("contextMenu.dropTableChildObjectSuccess", &[("name", "name")]);
    assert_eq!(h.toasts().last(), Some(&success), "{:?}", h.toasts());
    assert!(h.node(USERS_COL).is_none(), "the row is gone");
    assert!(h.node(USERS_IDX_A).is_some() && h.node(USERS).is_some());
    assert_eq!(h.load_calls().len(), loads_before, "no refresh");
    assert!(h.cx.debug_bounds("object-confirm").is_none(), "closes on Confirm (RH:4885)");
}

/// `RH:3267-3269`: a failed child drop keeps the row and toasts `tableOperationFailed`.
#[gpui_kit::test]
fn child_drop_failure_toasts_table_operation_failed(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    h.with_children();
    h.fake.answer_execute(Err("no such index".into()));
    h.act(ObjectAction::DropTableChild, USERS_IDX_A);
    h.confirm();
    let failed = h.text("contextMenu.tableOperationFailed", &[("message", "no such index")]);
    assert_eq!(h.toasts().last(), Some(&failed), "{:?}", h.toasts());
    assert!(h.node(USERS_IDX_A).is_some(), "no follow-up");
}

/// R15: a refused production prompt runs nothing: no toast and the row stays.
#[gpui_kit::test]
fn declined_child_drop_keeps_row_without_toast(cx: &mut TestAppContext) {
    let mut h = harness(cx, true);
    h.with_children();
    h.act(ObjectAction::DropTableChild, USERS_IDX_A);
    h.confirm();
    assert!(h.cx.debug_bounds("prompt-surface").is_some(), "the production prompt asks");
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(h.executed().is_empty());
    assert!(h.toasts().is_empty(), "{:?}", h.toasts());
    assert!(h.node(USERS_IDX_A).is_some());
}

/// `RH:2726-2749`: several indexes of one table batch under the index title, and the Task 3 path
/// runs one DROP INDEX each.
#[gpui_kit::test]
fn batch_index_drop_uses_index_titles(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    h.with_children();
    let nodes = h.tree_nodes(&[USERS_IDX_A, USERS_IDX_B]);
    h.act_batch(ObjectAction::BatchDrop, nodes);
    let title = h.text("contextMenu.confirmDropIndexTitle", &[]);
    let dialog = h.object_dialog();
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).title_text(cx).to_string()), title);
    let preview = h.object_dialog_sql();
    assert!(preview.contains("idx_a") && preview.contains("idx_b"), "{preview}");
    h.confirm();

    let success = h.text("contextMenu.batchDropSuccess", &[("count", "2")]);
    assert!(h.toasts().contains(&success), "{:?}", h.toasts());
    // One guarded run per index; the scripted reload may list them again, so the rows are not checked.
    let executed = h.executed();
    assert!(executed.len() == 2 && executed.iter().all(|sql| sql.contains("DROP INDEX")), "{executed:?}");
}

// ---------------------------------------------------------------------------------------------
// Database and schema actions (P3.2 Task 7)

use std::collections::VecDeque;
use std::path::PathBuf;

use dbx_core::db_admin_sql::{
    build_create_database_sql, build_create_schema_sql, build_rename_database_preflight_sql,
    build_sqlite_attach_database_sql, build_update_database_properties_sql, CreateDatabaseSqlOptions,
    DatabaseCreationTarget, DatabasePropertyEditSqlOptions, DatabasePropertyTarget, SchemaNameSqlOptions,
    SqliteAttachDatabaseSqlOptions,
};
use dbx_core::models::connection::AttachedDatabaseConfig;
use dbx_core::types::QueryResult;

use super::database::{apply_connection_edit, ConnectionEdit, DbAdminBackend, TestDbAdmin};
use crate::objects::batch::StatementOutcome;
use crate::objects::charset::fallback_create_database_charset_metadata;
use crate::objects::db_admin::{build_get_schema_comment_sql, StepStatus};
use crate::objects::dialogs::create_database::{
    CreateDatabaseDialog, CreateDatabasePreviewDialog, CreateDatabaseStepView, DEFAULT_CHARSET, DEFAULT_COLLATION,
};
use crate::objects::dialogs::properties::PropertiesDialog;
use crate::query::executor::{MultiOptions, QueryTarget};

/// One call of the database actions' backend.
#[derive(Clone, Debug, PartialEq)]
enum AdminCall {
    Connect(String),
    Query {
        database: String,
        schema: Option<String>,
        sql: String,
        max_rows: Option<usize>,
    },
    ListDatabases,
    /// `runner_calls`: how many runner calls had been made when the pool closed.
    Close {
        connection: String,
        database: String,
        runner_calls: usize,
    },
    Multi {
        database: String,
        sql: String,
        max_rows: Option<usize>,
        continue_on_error: bool,
    },
    Update {
        connection: String,
        edit: ConnectionEdit,
    },
}

/// Records every call; queries answer from a FIFO script (an error when it runs out), the plan step
/// succeeds unless scripted, edits apply to `config`.
struct FakeAdmin {
    runner: Rc<FakeRunner>,
    calls: RefCell<Vec<AdminCall>>,
    queries: RefCell<VecDeque<Result<QueryResult, String>>>,
    multi: RefCell<VecDeque<Result<Vec<StatementOutcome>, String>>>,
    databases: RefCell<Vec<String>>,
    config: RefCell<Option<ConnectionConfig>>,
}

impl FakeAdmin {
    fn calls(&self) -> Vec<AdminCall> {
        self.calls.borrow().clone()
    }

    fn answer_query(&self, answer: Result<QueryResult, String>) {
        self.queries.borrow_mut().push_back(answer);
    }
}

impl DbAdminBackend for FakeAdmin {
    fn ensure_connected(&self, connection_id: &str) -> LocalBoxFuture<'static, Result<(), String>> {
        self.calls.borrow_mut().push(AdminCall::Connect(connection_id.into()));
        future::ready(Ok(())).boxed_local()
    }

    fn query_rows(
        &self,
        target: &QueryTarget,
        sql: String,
        max_rows: Option<usize>,
    ) -> LocalBoxFuture<'static, Result<QueryResult, String>> {
        self.calls.borrow_mut().push(AdminCall::Query {
            database: target.database.clone(),
            schema: target.schema.clone(),
            sql,
            max_rows,
        });
        let answer = self.queries.borrow_mut().pop_front().unwrap_or_else(|| Err("no answer".into()));
        future::ready(answer).boxed_local()
    }

    fn list_databases(&self, _: &ConnectionConfig) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        self.calls.borrow_mut().push(AdminCall::ListDatabases);
        future::ready(Ok(self.databases.borrow().clone())).boxed_local()
    }

    fn close_database(&self, connection_id: &str, database: &str) -> LocalBoxFuture<'static, Result<(), String>> {
        let runner_calls = self.runner.calls().len();
        self.calls.borrow_mut().push(AdminCall::Close {
            connection: connection_id.into(),
            database: database.into(),
            runner_calls,
        });
        future::ready(Ok(())).boxed_local()
    }

    fn execute_multi(
        &self,
        target: &QueryTarget,
        sql: String,
        options: MultiOptions,
    ) -> LocalBoxFuture<'static, Result<Vec<StatementOutcome>, String>> {
        self.calls.borrow_mut().push(AdminCall::Multi {
            database: target.database.clone(),
            sql,
            max_rows: options.max_rows,
            continue_on_error: options.continue_on_error,
        });
        let answer = self.multi.borrow_mut().pop_front().unwrap_or_else(|| {
            Ok(vec![StatementOutcome { statement_index: Some(0), execution_error: false, message: None }])
        });
        future::ready(answer).boxed_local()
    }

    fn update_connection(
        &self,
        connection_id: &str,
        edit: ConnectionEdit,
    ) -> LocalBoxFuture<'static, Result<Option<ConnectionConfig>, String>> {
        self.calls.borrow_mut().push(AdminCall::Update { connection: connection_id.into(), edit: edit.clone() });
        let mut config = self.config.borrow_mut();
        let saved = config.as_mut().and_then(|config| apply_connection_edit(config, &edit).then(|| config.clone()));
        future::ready(Ok(saved)).boxed_local()
    }
}

fn query_result(columns: &[&str], rows: Vec<Vec<serde_json::Value>>) -> QueryResult {
    serde_json::from_value(json!({ "columns": columns, "rows": rows, "affected_rows": 0, "execution_time_ms": 0 }))
        .expect("query result")
}

/// A row of `connection` that the scripted tree does not list.
fn database_row(connection: &str, database: &str) -> TreeNode {
    let mut node = TreeNode::new(format!("{connection}:{database}"), database, NodeType::Database);
    node.connection_id = Some(connection.into());
    node.database = Some(database.into());
    node
}

fn connection_row(connection: &str) -> TreeNode {
    let mut node = TreeNode::new(connection, connection, NodeType::Connection);
    node.connection_id = Some(connection.into());
    node
}

impl H {
    fn install_admin(&mut self) -> Rc<FakeAdmin> {
        let admin = Rc::new(FakeAdmin {
            runner: self.fake.clone(),
            calls: RefCell::default(),
            queries: RefCell::default(),
            multi: RefCell::default(),
            databases: RefCell::default(),
            config: RefCell::default(),
        });
        let backend: Rc<dyn DbAdminBackend> = admin.clone();
        self.cx.update(|_, cx| cx.set_global(TestDbAdmin(backend)));
        admin
    }

    /// Runs `action` on `node` without expecting a particular dialog.
    fn act_plain(&mut self, action: ObjectAction, node: TreeNode) {
        let workspace = self.workspace.clone();
        self.cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.on_object_action(action, node.clone(), vec![node], ActionOrigin::Sidebar, window, cx)
            })
        });
        self.cx.run_until_parked();
    }

    fn dialog_of<T: 'static>(&mut self) -> Entity<T> {
        self.cx.update(|window, cx| {
            overlay::host(window, cx)
                .and_then(|host| host.read(cx).dialog().cloned())
                .and_then(|view| view.downcast::<T>().ok())
                .expect("the dialog in the dialog layer")
        })
    }

    fn runner_calls(&self) -> Vec<Call> {
        self.fake.calls()
    }

    /// Opens Create Database on the MySQL connection `c3`, types `name` and previews it.
    fn preview_database(&mut self, name: &str) -> (Entity<CreateDatabaseDialog>, Entity<CreateDatabasePreviewDialog>) {
        self.act_plain(ObjectAction::CreateNamespace, connection_row("c3"));
        assert!(self.cx.debug_bounds("create-database-dialog").is_some(), "the form is open");
        let form = self.dialog_of::<CreateDatabaseDialog>();
        let typed = form.clone();
        self.cx.update(|window, cx| typed.update(cx, |form, cx| form.set_name(name, window, cx)));
        self.cx.run_until_parked();
        click(&mut self.cx, "create-database-preview");
        self.cx.run_until_parked();
        assert!(self.cx.debug_bounds("create-database-dialog").is_none(), "the form makes way");
        assert!(self.cx.debug_bounds("create-database-preview-dialog").is_some(), "the preview is open");
        let preview = self.dialog_of::<CreateDatabasePreviewDialog>();
        (form, preview)
    }
}

/// The SQL of the MySQL `c3` create step for `name` with the dialog defaults.
fn mysql_create_sql(name: &str) -> String {
    build_create_database_sql(CreateDatabaseSqlOptions {
        database_type: Some(DatabaseType::Mysql),
        driver_profile: None,
        target: Some(DatabaseCreationTarget::Database),
        parent: None,
        name: name.into(),
        charset: Some(DEFAULT_CHARSET.into()),
        collation: Some(DEFAULT_COLLATION.into()),
    })
    .unwrap()
}

/// Review Focus 5 (`RH:4191`): the DROP runs on `""`; a failed reload removes the row (`RH:4198-4202`);
/// the dialog closes when the run settled.
#[gpui_kit::test]
fn drop_database_runs_without_database(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let admin = h.install_admin();
    h.script.failing.borrow_mut().insert("c1".into());
    let loads_before = h.load_calls().len();
    let node = h.node("c1:main").expect("the database row");
    h.act_plain(ObjectAction::DropDatabase, node);
    assert!(h.cx.debug_bounds("object-confirm").is_some(), "the confirm is open");
    let title = h.text("contextMenu.confirmDropDatabaseTitle", &[]);
    let dialog = h.object_dialog();
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).title_text(cx).to_string()), title);
    assert!(h.object_dialog_sql().starts_with("DROP DATABASE"), "{}", h.object_dialog_sql());
    h.confirm();

    let calls = h.runner_calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    match &calls[0] {
        Call::Execute { target, sql, .. } => {
            assert_eq!((target.connection_id.as_str(), target.database.as_str()), ("c1", ""));
            assert!(sql.starts_with("DROP DATABASE") && sql.contains("main"), "{sql}");
        }
        other => panic!("a query, not {other:?}"),
    }
    assert_eq!(admin.calls(), [AdminCall::Connect("c1".into())]);
    let success = h.text("contextMenu.dropDatabaseSuccess", &[("name", "main")]);
    assert!(h.toasts().contains(&success), "{:?}", h.toasts());
    assert!(h.load_calls()[loads_before..].contains(&"c1".to_string()), "the connection's rows reload");
    assert!(h.node("c1:main").is_none(), "the failed reload removes the row");
    assert!(h.cx.debug_bounds("object-confirm").is_none(), "closed when the run settled");
}

/// Review Focus 5 (`RH:3134-3171`): the preflight on the maintenance database, then (after the guard)
/// the target's pool closes, then the script runs there with the terminate step for the active sessions.
#[gpui_kit::test]
fn rename_database_closes_pool_then_runs_on_maintenance_db(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let admin = h.install_admin();
    let columns = ["active_connections", "prepared_transactions", "is_owner"];
    admin.answer_query(Ok(query_result(&columns, vec![vec![json!(2), json!(0), json!("t")]])));
    h.act_plain(ObjectAction::RenameDatabase, database_row("c2", "shop"));
    assert!(h.cx.debug_bounds("rename-dialog").is_some(), "the rename dialog is open");
    let dialog = h.rename_dialog();
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).name(cx)), "shop", "seeded with the label");
    h.type_name(&dialog, "shop_v2");
    match h.cx.update(|_, cx| dialog.read(cx).preview().clone()) {
        RenamePreview::Sql(sql) => {
            assert!(sql.starts_with("ALTER DATABASE") && !sql.contains("pg_terminate_backend"), "{sql}")
        }
        other => panic!("a SQL preview, not {other:?}"),
    }
    h.confirm_rename();

    // `c2` saves `app`, which is not the target: it is the maintenance database.
    let preflight = build_rename_database_preflight_sql(Some(DatabaseType::Postgres), "shop").unwrap();
    assert_eq!(
        admin.calls(),
        [
            AdminCall::Connect("c2".into()),
            AdminCall::Query { database: "app".into(), schema: None, sql: preflight, max_rows: None },
            AdminCall::Close { connection: "c2".into(), database: "shop".into(), runner_calls: 0 },
        ],
        "preflight, then the pool closes before anything runs"
    );
    let calls = h.runner_calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    match &calls[0] {
        Call::Script { target, sql } => {
            assert_eq!((target.connection_id.as_str(), target.database.as_str()), ("c2", "app"));
            assert!(sql.contains("pg_terminate_backend") && sql.contains("RENAME TO"), "{sql}");
        }
        other => panic!("a script, not {other:?}"),
    }
    let success = h.text("contextMenu.renameObjectSuccess", &[("oldName", "shop"), ("newName", "shop_v2")]);
    assert_eq!(h.toasts().last(), Some(&success), "{:?}", h.toasts());
    assert!(h.cx.debug_bounds("rename-dialog").is_none(), "the dialog closes");
}

/// Review Focus 5 (`RH:3152-3155`): a user who does not own the database gets the inline error and
/// nothing is closed or written.
#[gpui_kit::test]
fn rename_database_not_owner_shows_inline_error(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let admin = h.install_admin();
    let columns = ["active_connections", "prepared_transactions", "is_owner"];
    admin.answer_query(Ok(query_result(&columns, vec![vec![json!(0), json!(0), json!("f")]])));
    h.act_plain(ObjectAction::RenameDatabase, database_row("c2", "shop"));
    let dialog = h.rename_dialog();
    h.type_name(&dialog, "shop_v2");
    h.confirm_rename();

    let expected = h.text("contextMenu.renameDatabaseNotOwner", &[("name", "shop")]);
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).error().map(str::to_string)), Some(expected));
    assert!(h.cx.debug_bounds("rename-error").is_some(), "the error shows inline");
    assert!(h.cx.debug_bounds("rename-dialog").is_some(), "the dialog stays");
    assert!(h.runner_calls().is_empty(), "no write");
    assert!(!admin.calls().iter().any(|call| matches!(call, AdminCall::Close { .. })), "no pool closed");
    assert!(h.toasts().is_empty(), "{:?}", h.toasts());
    assert!(h.cx.update(|_, cx| !dialog.read(cx).is_confirm_disabled(cx)), "not busy any more");
}

/// `RH:3156-3159`: pending prepared transactions stop the rename too.
#[gpui_kit::test]
fn rename_database_prepared_transactions_stop_it(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let admin = h.install_admin();
    let columns = ["active_connections", "prepared_transactions", "is_owner"];
    admin.answer_query(Ok(query_result(&columns, vec![vec![json!(0), json!(3), json!(true)]])));
    h.act_plain(ObjectAction::RenameDatabase, database_row("c2", "shop"));
    let dialog = h.rename_dialog();
    h.type_name(&dialog, "shop_v2");
    h.confirm_rename();
    let expected = h.text("contextMenu.renameDatabasePreparedTransactions", &[("name", "shop"), ("count", "3")]);
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).error().map(str::to_string)), Some(expected));
    assert!(h.runner_calls().is_empty());
}

/// `loadCreateDatabaseCharsetMetadata` (`RH:3903-3935`): the reads run on `""` with Vue's caps; when they
/// fail the selects keep the fallback options and the defaults.
#[gpui_kit::test]
fn create_database_dialog_uses_charset_fallback_on_error(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let admin = h.install_admin();
    h.act_plain(ObjectAction::CreateNamespace, connection_row("c3"));
    let form = h.dialog_of::<CreateDatabaseDialog>();
    let queries: Vec<(String, String, Option<usize>)> = admin
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            AdminCall::Query { database, sql, max_rows, .. } => Some((database, sql, max_rows)),
            _ => None,
        })
        .collect();
    assert_eq!(
        queries,
        [
            (String::new(), "SHOW CHARACTER SET".to_string(), Some(1_000)),
            (String::new(), "SHOW COLLATION".to_string(), Some(10_000)),
        ]
    );
    let (meta, values, shown) = h.cx.update(|_, cx| {
        let fields = form.read(cx).charset_fields().expect("MySQL shows the charset selects");
        (fields.metadata().clone(), form.read(cx).charset_values(), fields.charset.read(cx).value().to_string())
    });
    assert_eq!(meta, fallback_create_database_charset_metadata());
    assert_eq!(values, (DEFAULT_CHARSET.to_string(), DEFAULT_COLLATION.to_string()));
    assert_eq!(shown, DEFAULT_CHARSET, "the select shows the default");
}

/// `SD:148-161`: Cancel on the preview returns to the form with what was typed; nothing ran.
#[gpui_kit::test]
fn create_database_preview_back_returns_to_form(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let admin = h.install_admin();
    let (form, preview) = h.preview_database("shop2");
    let expected = format!("-- create database shop2 (connection scope)\n{}", mysql_create_sql("shop2"));
    assert_eq!(h.cx.update(|_, cx| preview.read(cx).sql().to_string()), expected);

    click(&mut h.cx, "create-database-preview-cancel");
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("create-database-preview-dialog").is_none());
    assert!(h.cx.debug_bounds("create-database-dialog").is_some(), "back to the form");
    assert_eq!(h.cx.update(|_, cx| form.read(cx).name(cx)), "shop2");
    assert!(h.runner_calls().is_empty());
    assert!(!admin.calls().iter().any(|call| matches!(call, AdminCall::Multi { .. })), "nothing applied");
}

/// `RH:4100-4129`: the step's MySQL access-denied failure gets the permission hint, shows under the step
/// and toasts `createDatabaseFailed`; nothing reloads.
#[gpui_kit::test]
fn create_database_failure_appends_mysql_hint(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let admin = h.install_admin();
    let denied = "ERROR 1044 (42000): Access denied for user 'u'@'%' to database 'shop2'";
    admin.multi.borrow_mut().push_back(Ok(vec![StatementOutcome {
        statement_index: Some(0),
        execution_error: true,
        message: Some(denied.into()),
    }]));
    let (_, preview) = h.preview_database("shop2");
    click(&mut h.cx, "create-database-apply");
    h.cx.run_until_parked();

    let multi: Vec<AdminCall> =
        admin.calls().into_iter().filter(|call| matches!(call, AdminCall::Multi { .. })).collect();
    assert_eq!(
        multi,
        [AdminCall::Multi {
            database: String::new(),
            sql: mysql_create_sql("shop2"),
            max_rows: Some(1_000),
            continue_on_error: true
        }]
    );
    let hint = h.text("contextMenu.mysqlCreateDatabasePermissionHint", &[]);
    let label = h.text("contextMenu.createDatabaseStep", &[("database", "shop2")]);
    assert_eq!(
        h.cx.update(|_, cx| preview.read(cx).results().to_vec()),
        [CreateDatabaseStepView { label, status: StepStatus::Failed(format!("{denied}\n\n{hint}")) }]
    );
    let failed = h.text("contextMenu.createDatabaseFailed", &[("name", "shop2")]);
    assert_eq!(h.toasts().last(), Some(&failed), "{:?}", h.toasts());
    assert!(!admin.calls().iter().any(|call| matches!(call, AdminCall::Update { .. })), "no visible-database edit");
    assert!(h.cx.debug_bounds("create-database-result-close").is_some(), "Close replaces Apply");
}

/// Review Focus 5 (`RH:4216-4229`): Dameng's connection-level schema runs on `""` and reloads the
/// connection's rows.
#[gpui_kit::test]
fn connection_level_schema_runs_on_empty_database(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    h.install_admin();
    h.act_plain(ObjectAction::CreateNamespace, connection_row("c6"));
    assert!(h.cx.debug_bounds("name-prompt-dialog").is_some(), "the Create Schema dialog is open");
    let prompt = h.dialog_of::<NamePromptDialog>();
    h.cx.update(|window, cx| prompt.update(cx, |prompt, cx| prompt.set_name(" SALES ", window, cx)));
    h.cx.run_until_parked();
    click(&mut h.cx, "name-prompt-confirm");
    h.cx.run_until_parked();

    let expected = build_create_schema_sql(SchemaNameSqlOptions {
        database_type: Some(DatabaseType::Dameng),
        name: "SALES".into(),
    })
    .unwrap();
    let calls = h.runner_calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    match &calls[0] {
        Call::Execute { target, sql, .. } => {
            assert_eq!((target.connection_id.as_str(), target.database.as_str()), ("c6", ""));
            assert_eq!(sql, &expected);
        }
        other => panic!("a query, not {other:?}"),
    }
    let success = h.text("contextMenu.createSchemaSuccess", &[("name", "SALES")]);
    assert_eq!(h.toasts().last(), Some(&success), "{:?}", h.toasts());
}

/// `RH:3757-3759`: a failed comment read starts the dialog empty, with the preview of the empty comment.
#[gpui_kit::test]
fn schema_comment_load_failure_starts_empty(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let admin = h.install_admin();
    let mut node = TreeNode::new("c2:app:public", "public", NodeType::Schema);
    node.connection_id = Some("c2".into());
    node.database = Some("app".into());
    node.schema = Some("public".into());
    h.act_plain(ObjectAction::EditSchemaComment, node);
    assert!(h.cx.debug_bounds("schema-comment-dialog").is_some(), "the dialog is open");
    let dialog = h.dialog_of::<PropertiesDialog>();

    let read = build_get_schema_comment_sql(Some(DatabaseType::Postgres), "public").unwrap();
    assert_eq!(
        admin.calls(),
        [
            AdminCall::Connect("c2".into()),
            AdminCall::Query { database: "app".into(), schema: Some("public".into()), sql: read, max_rows: Some(1) },
        ]
    );
    let (loading, comment, preview) = h.cx.update(|_, cx| {
        let dialog = dialog.read(cx);
        (dialog.is_loading(), dialog.values(cx).comment, dialog.preview().to_string())
    });
    assert!(!loading, "loaded");
    assert_eq!(comment, "");
    let expected = build_update_database_properties_sql(DatabasePropertyEditSqlOptions {
        database_type: Some(DatabaseType::Postgres),
        driver_profile: None,
        target: DatabasePropertyTarget::Schema,
        name: "public".into(),
        charset: None,
        collation: None,
        comment: Some(String::new()),
    })
    .unwrap();
    assert_eq!(preview, expected);
    assert!(h.toasts().is_empty(), "{:?}", h.toasts());
}

/// `RH:3641-3686`, `RH:3716-3718`: the MySQL properties load (the charsets fall back, the database's own
/// values from SCHEMATA), and a charset change moves the collation and the preview.
#[gpui_kit::test]
fn properties_preview_follows_charset_change(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let admin = h.install_admin();
    admin.answer_query(Err("no SHOW".into()));
    admin.answer_query(Err("no SHOW".into()));
    admin.answer_query(Ok(query_result(
        &["charset", "collation"],
        vec![vec![json!("utf8mb4"), json!("utf8mb4_unicode_ci")]],
    )));
    h.act_plain(ObjectAction::EditDatabaseProperties, database_row("c3", "shop"));
    assert!(h.cx.debug_bounds("database-properties-dialog").is_some(), "the dialog is open");
    let dialog = h.dialog_of::<PropertiesDialog>();
    let schemata = admin.calls().into_iter().find_map(|call| match call {
        AdminCall::Query { database, sql, max_rows, .. } if sql.contains("SCHEMATA") => Some((database, max_rows)),
        _ => None,
    });
    assert_eq!(schemata, Some(("shop".to_string(), Some(1))), "the values load on the database, one row");
    let expected = |charset: &str, collation: &str| {
        build_update_database_properties_sql(DatabasePropertyEditSqlOptions {
            database_type: Some(DatabaseType::Mysql),
            driver_profile: None,
            target: DatabasePropertyTarget::Database,
            name: "shop".into(),
            charset: Some(charset.into()),
            collation: Some(collation.into()),
            comment: None,
        })
        .unwrap()
    };
    let preview = h.cx.update(|_, cx| dialog.read(cx).preview().to_string());
    assert_eq!(preview, expected("utf8mb4", "utf8mb4_unicode_ci"));
    assert!(h.cx.update(|_, cx| !dialog.read(cx).is_loading()));

    h.cx.update(|_, cx| dialog.update(cx, |dialog, cx| dialog.choose_charset("latin1", cx)));
    h.cx.run_until_parked();
    let (values, preview) = h.cx.update(|_, cx| (dialog.read(cx).values(cx), dialog.read(cx).preview().to_string()));
    assert_eq!((values.charset.as_str(), values.collation.as_str()), ("latin1", "latin1_swedish_ci"));
    assert_eq!(preview, expected("latin1", "latin1_swedish_ci"));
    assert!(h.cx.debug_bounds("database-properties-preview").is_some());
}

/// `RH:3984-4027`: the Open panel, a unique alias, `ATTACH` on `""`, the file saved on the connection, the
/// list reloaded, the new row selected and the toast.
#[gpui_kit::test]
fn sqlite_attach_saves_attached_database_and_selects_row(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let admin = h.install_admin();
    *admin.databases.borrow_mut() = vec!["main".into()];
    let saved = h.cx.update(|_, cx| h.workspace.read(cx).saved_connections().iter().find(|c| c.id == "c1").cloned());
    *admin.config.borrow_mut() = saved;
    h.script.loads.borrow_mut().insert(
        "c1".into(),
        vec![row("c1:main", "main", NodeType::Database), row("c1:sales", "sales", NodeType::Database)],
    );

    h.act_plain(ObjectAction::CreateNamespace, connection_row("c1"));
    assert!(h.cx.did_prompt_for_paths(), "the Open panel shows");
    let path = PathBuf::from("/tmp/data/sales.db");
    let chosen = path.clone();
    h.cx.simulate_path_prompt_response(move |_| Some(vec![chosen]));
    h.cx.run_until_parked();

    let path_text = path.to_string_lossy().into_owned();
    let attach = build_sqlite_attach_database_sql(SqliteAttachDatabaseSqlOptions {
        path: path_text.clone(),
        name: "sales".into(),
    });
    let calls = h.runner_calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    match &calls[0] {
        Call::Execute { target, sql, .. } => {
            assert_eq!((target.connection_id.as_str(), target.database.as_str()), ("c1", ""));
            assert_eq!(sql, &attach);
        }
        other => panic!("a query, not {other:?}"),
    }
    let edit = ConnectionEdit::AttachDatabase { name: "sales".into(), path: path_text.clone() };
    assert!(admin.calls().contains(&AdminCall::ListDatabases));
    assert!(admin.calls().contains(&AdminCall::Update { connection: "c1".into(), edit }));
    let attached = h.cx.update(|_, cx| {
        h.workspace.read(cx).saved_connections().iter().find(|c| c.id == "c1").unwrap().attached_databases.clone()
    });
    assert_eq!(attached, [AttachedDatabaseConfig { name: "sales".into(), path: path_text }]);
    let tree = h.tree.clone();
    let selected = h.cx.update(|_, cx| tree.read(cx).selected_node().map(|node| node.id.clone()));
    assert_eq!(selected.as_deref(), Some("c1:sales"), "the new row is selected");
    let success = h.text("contextMenu.attachSqliteDatabaseSuccess", &[("name", "sales")]);
    assert_eq!(h.toasts().last(), Some(&success), "{:?}", h.toasts());
}

// ---------------------------------------------------------------------------------------------
// P3.2 fix round (fixer 2): ledger items (c), (f), (g)

/// Ledger (c) (`refreshTreeNode`'s catch, `CS:6869-6883`): when the reload after a drop fails, the
/// database row keeps its rows and stays open, no `connectFailed` shows, and only the dropped row goes,
/// with `objectDropRefreshFailed` (`RH:3243-3249`).
#[gpui_kit::test]
fn drop_object_refresh_failure_restores_the_rows(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    h.script.failing.borrow_mut().insert("c1:main".into());
    h.act(ObjectAction::DropObject, VIEW);
    h.confirm();

    assert!(h.node(VIEW).is_none(), "the dropped row goes");
    assert!(h.node(USERS).is_some() && h.node(ORDERS).is_some(), "the other rows stay");
    let tree = h.tree.clone();
    let (open, loaded) = h.cx.update(|_, cx| {
        let state = tree.read(cx).state();
        (
            state.expanded.contains("c1:main") && state.expanded.contains("c1:main:__tables"),
            state.loaded.contains("c1:main"),
        )
    });
    assert!(open, "the database row and its folder stay open");
    assert!(loaded, "the database row stays loaded");
    let success = h.text("contextMenu.dropViewSuccess", &[("name", "v_users")]);
    let failed = h.text("contextMenu.objectDropRefreshFailed", &[("message", "metadata unavailable")]);
    assert_eq!(h.toasts(), [success, failed], "no connectFailed in between");
}

/// Ledger (f) (`RH:3176-3181`): the renamed database row takes the new name in place (same id), its pin
/// follows under the new key, the pool closes first (`closeDatabaseConnection`), and only that row
/// reloads, not the connection's list.
#[gpui_kit::test]
fn rename_database_relabels_the_row_and_keeps_the_pin(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let admin = h.install_admin();
    let mut shop = TreeNode::new("c2:shop", "shop", NodeType::Database);
    shop.connection_id = Some("c2".into());
    shop.database = Some("shop".into());
    h.script.loads.borrow_mut().insert("c2".into(), vec![shop]);
    let tree = h.tree.clone();
    h.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.toggle("c2", cx)));
    h.cx.run_until_parked();
    let old_key = h.pin("c2:shop");
    let columns = ["active_connections", "prepared_transactions", "is_owner"];
    admin.answer_query(Ok(query_result(&columns, vec![vec![json!(0), json!(0), json!("t")]])));
    let loads_before = h.load_calls().len();

    let node = h.node("c2:shop").expect("the database row");
    h.act_plain(ObjectAction::RenameDatabase, node);
    let dialog = h.rename_dialog();
    h.type_name(&dialog, "shop_v2");
    h.confirm_rename();

    assert!(
        admin.calls().iter().any(|call| matches!(call, AdminCall::Close { database, .. } if database == "shop")),
        "{:?}",
        admin.calls()
    );
    let success = h.text("contextMenu.renameObjectSuccess", &[("oldName", "shop"), ("newName", "shop_v2")]);
    assert!(h.toasts().contains(&success), "{:?}", h.toasts());
    let row = h.node("c2:shop").expect("the same row, relabelled");
    assert_eq!((row.label.as_str(), row.database.as_deref()), ("shop_v2", Some("shop_v2")));
    let pins = h.last_pins();
    assert!(pins.contains(&pin_key(&row)) && !pins.contains(&old_key), "the pin follows the new name: {pins:?}");
    let reloaded = h.load_calls()[loads_before..].to_vec();
    assert!(reloaded.contains(&"c2:shop".to_string()), "the row reloads: {reloaded:?}");
    assert!(!reloaded.contains(&"c2".to_string()), "the connection's list does not: {reloaded:?}");
}

/// Records the tree's connects; the loads and pin saves are the script's.
struct ConnectRecorder {
    script: Rc<Script>,
    connects: RefCell<Vec<ConnectionConfig>>,
}

struct RecordingBackend(Rc<ConnectRecorder>);

impl SidebarBackend for RecordingBackend {
    fn connect(&self, config: ConnectionConfig) -> BoxFuture<'static, Result<String, String>> {
        self.0.connects.borrow_mut().push(config.clone());
        Box::pin(async move { Ok(config.id) })
    }

    fn disconnect(&self, _: String) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn load_children(
        &self,
        config: ConnectionConfig,
        node: TreeNode,
    ) -> BoxFuture<'static, Result<Option<Vec<TreeNode>>, String>> {
        Backend(self.0.script.clone()).load_children(config, node)
    }

    fn save_pinned(&self, ids: Vec<String>) -> BoxFuture<'static, Result<(), String>> {
        Backend(self.0.script.clone()).save_pinned(ids)
    }
}

/// Ledger (g) (`updateConnection`, `CS:3428-3450`): the attached file changes the runtime fingerprint,
/// so after the attach the connection opens a new session on the saved config (the file included)
/// before its rows reload; it stays connected and the toast shows.
#[gpui_kit::test]
fn sqlite_attach_reconnects_on_the_saved_config(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let recorder = Rc::new(ConnectRecorder { script: h.script.clone(), connects: RefCell::default() });
    let backend = Rc::new(RecordingBackend(recorder.clone()));
    let tree = h.tree.clone();
    h.cx.update(|_, cx| tree.update(cx, |tree, _| tree.set_backend(backend)));
    let admin = h.install_admin();
    *admin.databases.borrow_mut() = vec!["main".into()];
    let saved = h.cx.update(|_, cx| h.workspace.read(cx).saved_connections().iter().find(|c| c.id == "c1").cloned());
    *admin.config.borrow_mut() = saved;
    h.script.loads.borrow_mut().insert(
        "c1".into(),
        vec![row("c1:main", "main", NodeType::Database), row("c1:sales", "sales", NodeType::Database)],
    );
    let loads_before = h.load_calls().len();

    h.act_plain(ObjectAction::CreateNamespace, connection_row("c1"));
    let path = PathBuf::from("/tmp/data/sales.db");
    h.cx.simulate_path_prompt_response(move |_| Some(vec![path]));
    h.cx.run_until_parked();

    let connects = recorder.connects.borrow().clone();
    assert_eq!(connects.len(), 1, "one new session");
    let attached: Vec<&str> = connects[0].attached_databases.iter().map(|database| database.name.as_str()).collect();
    assert_eq!(attached, ["sales"], "on the saved config");
    assert!(h.cx.update(|_, cx| tree.read(cx).connected_ids().contains("c1")), "connected again");
    assert!(h.load_calls()[loads_before..].contains(&"c1".to_string()), "the rows reload");
    let success = h.text("contextMenu.attachSqliteDatabaseSuccess", &[("name", "sales")]);
    assert_eq!(h.toasts().last(), Some(&success), "{:?}", h.toasts());
}

/// `DTD:814-818`: a finished transfer reloads the target's tree through `refresh_object_list`, with
/// the request's target schema and catalog.
#[gpui_kit::test]
fn done_transfer_refreshes_target_schema_node(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let workspace = h.workspace.clone();
    let refresh = h.cx.update(|_, cx| workspace.read(cx).transfer_target_refresh(cx));
    let mut request = crate::data_transfer::test_support::request("t1", &["users"]);
    request.target_connection_id = "c1".into();
    request.target_database = "main".into();
    request.target_schema = String::new();

    h.script.load_calls.borrow_mut().clear();
    h.cx.update(|_, cx| refresh(&request, cx));
    h.cx.run_until_parked();
    assert!(h.script.load_calls.borrow().iter().any(|id| id == "c1:main"), "{:?}", h.script.load_calls.borrow());

    // A schema the tree has no row for falls back to the database row (`refreshObjectListTreeNode`).
    request.target_schema = "s1".into();
    h.script.load_calls.borrow_mut().clear();
    h.cx.update(|_, cx| refresh(&request, cx));
    h.cx.run_until_parked();
    let calls = h.script.load_calls.borrow().clone();
    assert!(calls.iter().any(|id| id == "c1:main"), "{calls:?}");
    assert!(!calls.iter().any(|id| id == "c1:main:s1"), "{calls:?}");

    // A catalog of the request is passed on: no database or catalog row of it exists, so Vue falls back
    // to the connection row, and that is the first thing reloaded.
    request.target_schema = String::new();
    request.target_catalog = Some("hive".into());
    h.script.load_calls.borrow_mut().clear();
    h.cx.update(|_, cx| refresh(&request, cx));
    h.cx.run_until_parked();
    let calls = h.script.load_calls.borrow().clone();
    assert_eq!(calls.first().map(String::as_str), Some("c1"), "{calls:?}");
}
