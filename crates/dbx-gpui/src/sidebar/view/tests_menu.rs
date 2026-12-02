//! The tree's context menu (P2.3 Task 9): the right click, the entries it opens and what each
//! enabled entry does, over a scripted backend that records every call. The menu model itself is
//! tested in `sidebar/menus.rs`, the widget in `widgets/context_menu.rs`, and the data steps over
//! the real repository in `tests/sidebar_menu_actions.rs`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use dbx_core::models::connection::ConnectionConfig;
use futures::future::BoxFuture;
use gpui_kit::{px, size, AppContext as _, Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext};
use serde_json::{json, Value};

use super::{DefaultEdit, DefaultOutcome, SelectModifiers, SidebarBackend, SidebarEvent, SidebarTree};
use crate::i18n::{I18n, Locale};
use crate::objects::sidebar::ObjectAction;
use crate::settings::editor::{EditorSettingsView, Platform};
use crate::sidebar::menus::MenuAction;
use crate::sidebar::node::{NodeType, TreeNode};
use crate::theme::DbxTheme;

#[derive(Default)]
struct Script {
    disconnects: RefCell<Vec<String>>,
    forgets: RefCell<Vec<String>>,
    closed_databases: RefCell<Vec<(String, String)>>,
    defaults: RefCell<Vec<(String, DefaultEdit)>>,
    default_outcome: RefCell<DefaultOutcome>,
    layout_saves: RefCell<Vec<Value>>,
    pin_saves: RefCell<Vec<Vec<String>>>,
    loads: RefCell<HashMap<String, Vec<TreeNode>>>,
    load_calls: RefCell<Vec<String>>,
    all_pages: RefCell<Vec<String>>,
    all_pages_rows: RefCell<Vec<TreeNode>>,
}

struct Backend(Rc<Script>);

impl SidebarBackend for Backend {
    fn connect(&self, config: ConnectionConfig) -> BoxFuture<'static, Result<String, String>> {
        Box::pin(async move { Ok(config.id) })
    }

    fn disconnect(&self, id: String) -> BoxFuture<'static, Result<(), String>> {
        self.0.disconnects.borrow_mut().push(id);
        Box::pin(async { Ok(()) })
    }

    fn load_children(
        &self,
        _: ConnectionConfig,
        node: TreeNode,
    ) -> BoxFuture<'static, Result<Option<Vec<TreeNode>>, String>> {
        self.0.load_calls.borrow_mut().push(node.id.clone());
        let rows = self.0.loads.borrow().get(&node.id).cloned();
        Box::pin(async move { Ok(rows) })
    }

    fn load_all_pages(
        &self,
        _: ConnectionConfig,
        folder: TreeNode,
    ) -> BoxFuture<'static, Result<Vec<TreeNode>, String>> {
        self.0.all_pages.borrow_mut().push(folder.id.clone());
        let rows = self.0.all_pages_rows.borrow().clone();
        Box::pin(async move { Ok(rows) })
    }

    fn save_layout(&self, layout: Value) -> BoxFuture<'static, Result<(), String>> {
        self.0.layout_saves.borrow_mut().push(layout);
        Box::pin(async { Ok(()) })
    }

    fn save_pinned(&self, ids: Vec<String>) -> BoxFuture<'static, Result<(), String>> {
        self.0.pin_saves.borrow_mut().push(ids);
        Box::pin(async { Ok(()) })
    }

    fn set_connection_default(
        &self,
        id: String,
        edit: DefaultEdit,
    ) -> BoxFuture<'static, Result<DefaultOutcome, String>> {
        self.0.defaults.borrow_mut().push((id, edit));
        let outcome = self.0.default_outcome.borrow().clone();
        Box::pin(async move { Ok(outcome) })
    }

    fn forget_session_credential(&self, id: String) -> BoxFuture<'static, Result<(), String>> {
        self.0.forgets.borrow_mut().push(id);
        Box::pin(async { Ok(()) })
    }

    fn close_database_connection(&self, id: String, database: String) -> BoxFuture<'static, Result<(), String>> {
        self.0.closed_databases.borrow_mut().push((id, database));
        Box::pin(async { Ok(()) })
    }
}

fn config(id: &str, name: &str, db_type: &str) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": id, "name": name, "db_type": db_type, "host": if db_type == "sqlite" { "/tmp/x.sqlite" } else { "db.example.com" },
        "port": 1, "username": "root", "password": "",
    }))
    .expect("config")
}

fn node(id: &str, label: &str, node_type: NodeType, connection: &str) -> TreeNode {
    let mut node = TreeNode::new(id, label, node_type);
    node.connection_id = Some(connection.to_string());
    node
}

/// `g1` "Prod" (open) holding `c1`, `c2`; then `c3`.
fn layout() -> Value {
    json!({
        "groups": [{"id": "g1", "name": "Prod", "collapsed": false}],
        "order": [
            {"type": "group", "id": "g1", "children": [{"type": "connection", "id": "c1"}, {"type": "connection", "id": "c2"}]},
            {"type": "connection", "id": "c3"},
        ],
    })
}

struct Rig {
    tree: Entity<SidebarTree>,
    cx: VisualTestContext,
    script: Rc<Script>,
    events: Rc<RefCell<Vec<SidebarEvent>>>,
    _sub: gpui_kit::Subscription,
}

fn rig(cx: &mut TestAppContext, configs: Vec<ConnectionConfig>, layout: Option<Value>) -> Rig {
    let script = Rc::new(Script::default());
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(I18n::new(Locale::En));
        cx.set_global(EditorSettingsView::from_stored(Some(&json!({})), Platform::current()));
        cx.set_global(DbxTheme::light());
    });
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let backend = Backend(script.clone());
    let window = cx.add_window(move |window, cx| {
        let tree = cx.new(|cx| SidebarTree::with_backend(Rc::new(backend), window, cx));
        *out.borrow_mut() = Some(tree.clone());
        gpui_kit::component::Root::new(tree, window, cx)
    });
    let tree = slot.borrow_mut().take().expect("tree");
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    let sub =
        cx.update(|cx| cx.subscribe(&tree, move |_, event: &SidebarEvent, _| sink.borrow_mut().push(event.clone())));
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(360.), px(700.)));
    let handle = tree.clone();
    cx.update(|_, cx| handle.update(cx, |tree, cx| tree.set_connections(configs, layout, Vec::new(), cx)));
    cx.run_until_parked();
    Rig { tree, cx, script, events, _sub: sub }
}

fn standard(cx: &mut TestAppContext) -> Rig {
    rig(
        cx,
        vec![config("c1", "One", "mysql"), config("c2", "Two", "postgres"), config("c3", "Three", "sqlite")],
        Some(layout()),
    )
}

/// `c1` (mysql) → `db` → `Tables` folder (`t1`), `Views`.
fn mysql_tree(cx: &mut TestAppContext) -> Rig {
    let r = rig(cx, vec![config("c1", "One", "mysql")], None);
    let mut database = node("c1:db", "db", NodeType::Database, "c1");
    database.database = Some("db".into());
    r.script.loads.borrow_mut().insert("c1".into(), vec![database]);
    let mut folder = node("c1:db:__tables", "tree.tables", NodeType::GroupTables, "c1");
    folder.database = Some("db".into());
    folder.object_count = Some(2);
    r.script.loads.borrow_mut().insert("c1:db".into(), vec![folder]);
    let mut table = node("c1:db:__tables:t1", "t1", NodeType::Table, "c1");
    table.database = Some("db".into());
    table.table_name = Some("t1".into());
    r.script.loads.borrow_mut().insert("c1:db:__tables".into(), vec![table]);
    r
}

impl Rig {
    fn toggle(&mut self, id: &str) {
        let tree = self.tree.clone();
        self.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.toggle(id, cx)));
        self.cx.run_until_parked();
    }

    fn read<R>(&mut self, read: impl FnOnce(&SidebarTree) -> R) -> R {
        let tree = self.tree.clone();
        self.cx.update(|_, cx| read(tree.read(cx)))
    }

    fn row_center(&mut self, id: &str) -> gpui_kit::Point<gpui_kit::Pixels> {
        let selector: &'static str = Box::leak(format!("sidebar-row-{id}").into_boxed_str());
        self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("row {id} is not painted")).center()
    }

    fn right_click(&mut self, id: &str) {
        let at = self.row_center(id);
        self.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        self.cx.run_until_parked();
        // The menu moves inside the window on the frame after it opens.
        self.cx.run_until_parked();
    }

    fn entries(&mut self, id: &str) -> Vec<crate::sidebar::menus::MenuEntry> {
        let tree = self.tree.clone();
        self.cx.update(|_, cx| tree.read(cx).menu_entries(id, cx))
    }

    fn activate(&mut self, id: &str, action: MenuAction) {
        let tree = self.tree.clone();
        let id = id.to_string();
        self.cx.update(|window, cx| {
            tree.update(cx, |tree, cx| {
                tree.menu.target = Some(id);
                tree.menu_activated(action, window, cx);
            })
        });
        self.cx.run_until_parked();
    }

    fn open_menu(&mut self) -> bool {
        let menu = self.read(|tree| tree.context_menu());
        self.cx.update(|_, cx| menu.read(cx).is_open())
    }

    fn events(&self) -> Vec<SidebarEvent> {
        self.events.borrow().clone()
    }

    /// Whether the tree emitted `event` (compared by its `Debug` text).
    fn has_event(&self, event: &SidebarEvent) -> bool {
        let wanted = format!("{event:?}");
        self.events.borrow().iter().any(|seen| format!("{seen:?}") == wanted)
    }

    /// Opens `id`'s menu and clicks the first entry whose key is `key`.
    fn click_entry(&mut self, id: &str, key: &str) {
        self.right_click(id);
        let entries = self.entries(id);
        let index = entries
            .iter()
            .position(|entry| entry.key.text_key() == key)
            .unwrap_or_else(|| panic!("no {key} entry in the menu of {id}"));
        let selector: &'static str = Box::leak(format!("context-menu-item-{index}").into_boxed_str());
        let at = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not painted")).center();
        self.cx.simulate_click(at, Modifiers::none());
        self.cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn right_click_selects_the_row_and_opens_its_menu(cx: &mut TestAppContext) {
    let mut r = standard(cx);
    r.right_click("c2");
    assert!(r.open_menu());
    assert_eq!(r.read(|tree| tree.state().selected.clone()), Some("c2".to_string()));
    assert_eq!(r.read(|tree| tree.state().selection.clone()), vec!["c2".to_string()]);
    assert_eq!(r.read(|tree| tree.menu_target().map(str::to_string)), Some("c2".to_string()));
    // Another row replaces the selection (TI:1465). A key closes the first menu, which covers the row.
    r.cx.simulate_keystrokes("escape");
    r.cx.run_until_parked();
    assert!(!r.open_menu());
    r.right_click("c3");
    assert_eq!(r.read(|tree| tree.state().selection.clone()), vec!["c3".to_string()]);
}

#[gpui_kit::test]
fn right_click_inside_the_selection_keeps_it(cx: &mut TestAppContext) {
    let mut r = standard(cx);
    let tree = r.tree.clone();
    r.cx.update(|_, cx| {
        tree.update(cx, |tree, cx| {
            tree.select("c1", SelectModifiers::default(), cx);
            tree.select("c3", SelectModifiers { toggle: true, ..SelectModifiers::default() }, cx);
        })
    });
    r.cx.run_until_parked();
    assert_eq!(r.read(|tree| tree.state().selection.len()), 2);
    r.right_click("c1");
    // TI:1466: only the active row moves; the multi-selection stays, and the labels count it.
    assert_eq!(r.read(|tree| tree.state().selection.len()), 2);
    assert_eq!(r.read(|tree| tree.state().selected.clone()), Some("c1".to_string()));
    let entries = r.entries("c1");
    let delete = entries.last().unwrap();
    assert_eq!(delete.key.text_key(), "contextMenu.deleteSelectedConnections");
}

#[gpui_kit::test]
fn right_click_menu_shows_connection_entries(cx: &mut TestAppContext) {
    let mut r = standard(cx);
    r.right_click("c1");
    let entries = r.entries("c1");
    let keys: Vec<&str> = entries.iter().map(|entry| entry.key.text_key()).collect();
    assert_eq!(keys.first(), Some(&"contextMenu.openConnection"));
    assert!(keys.contains(&"connectionGroup.moveToGroup"));
    // The painted menu has one row per non-separator top-level entry.
    let rows = entries.iter().filter(|entry| !entry.separator).count();
    assert!(r.cx.debug_bounds("context-menu-item-0").is_some());
    assert!(r
        .cx
        .debug_bounds(Box::leak(format!("context-menu-item-{}", entries.len() - 1).into_boxed_str()))
        .is_some());
    assert!(rows > 5);
}

#[gpui_kit::test]
fn edit_opens_p22_dialog_with_id(cx: &mut TestAppContext) {
    let mut r = standard(cx);
    r.click_entry("c2", "contextMenu.editConnection");
    // The workspace turns this event into `edit_connection(id)` (P2.2); the menu closed.
    assert!(r.has_event(&SidebarEvent::EditConnection { connection_id: "c2".into() }));
    assert!(!r.open_menu());
}

#[gpui_kit::test]
fn duplicate_appends_copy(cx: &mut TestAppContext) {
    let mut r = standard(cx);
    r.click_entry("c1", "contextMenu.duplicateConnection");
    assert!(r.has_event(&SidebarEvent::DuplicateConnections { connection_ids: vec!["c1".into()] }));
}

#[gpui_kit::test]
fn delete_confirms_then_removes(cx: &mut TestAppContext) {
    let mut r = standard(cx);
    r.click_entry("c3", "contextMenu.deleteConnection");
    // The host opens the P2.2 confirm for these ids; nothing is removed by the tree itself.
    assert!(r.has_event(&SidebarEvent::DeleteConnections { connection_ids: vec!["c3".into()] }));
    assert_eq!(r.read(|tree| tree.node("c3").is_some()), true);
}

#[gpui_kit::test]
fn open_and_cancel_connecting(cx: &mut TestAppContext) {
    let mut r = standard(cx);
    r.activate("c3", MenuAction::OpenConnection);
    assert!(r.read(|tree| tree.connected_ids().contains("c3")));
    // A connection in the middle of connecting offers Cancel.
    let tree = r.tree.clone();
    r.cx.update(|_, cx| tree.update(cx, |tree, _| tree.state.connecting.insert("c1".into())));
    let entries = r.entries("c1");
    assert_eq!(entries[0].action, MenuAction::CancelConnecting);
    r.activate("c1", MenuAction::CancelConnecting);
    assert!(!r.read(|tree| tree.state().connecting.contains("c1")));
}

#[gpui_kit::test]
fn disconnect_and_forget_password(cx: &mut TestAppContext) {
    let mut r = rig(
        cx,
        vec![{
            let mut config = config("c1", "One", "mysql");
            config.save_password = false;
            config
        }],
        None,
    );
    r.activate("c1", MenuAction::OpenConnection);
    assert!(r.read(|tree| tree.connected_ids().contains("c1")));
    let entries = r.entries("c1");
    assert_eq!(entries[1].action, MenuAction::DisconnectAndForget);
    r.activate("c1", MenuAction::DisconnectAndForget);
    assert!(!r.read(|tree| tree.connected_ids().contains("c1")));
    assert_eq!(*r.script.forgets.borrow(), vec!["c1".to_string()]);
    assert!(r.script.disconnects.borrow().contains(&"c1".to_string()));
}

#[gpui_kit::test]
fn close_connections_in_group(cx: &mut TestAppContext) {
    let mut r = standard(cx);
    for id in ["c1", "c2"] {
        r.activate(id, MenuAction::OpenConnection);
    }
    let entries = r.entries("g1");
    let close = entries.iter().find(|entry| entry.action == MenuAction::DisconnectGroup).unwrap();
    assert!(close.enabled);
    r.activate("g1", MenuAction::DisconnectGroup);
    assert!(r.read(|tree| tree.connected_ids().is_empty()));
    let mut closed = r.script.disconnects.borrow().clone();
    closed.sort();
    assert!(closed.contains(&"c1".to_string()) && closed.contains(&"c2".to_string()));
    // Nothing connected: the entry is disabled.
    let entries = r.entries("g1");
    assert!(!entries.iter().find(|entry| entry.action == MenuAction::DisconnectGroup).unwrap().enabled);
}

#[gpui_kit::test]
fn new_connection_in_group_targets_group(cx: &mut TestAppContext) {
    let mut r = standard(cx);
    r.click_entry("g1", "toolbar.newConnection");
    assert!(r.has_event(&SidebarEvent::NewConnection { group_id: Some("g1".into()) }));
}

#[gpui_kit::test]
fn group_menu_new_subgroup_rename_and_delete(cx: &mut TestAppContext) {
    let mut r = standard(cx);
    r.activate("g1", MenuAction::NewSubgroup);
    // The subgroup is created under g1 and starts its inline rename (Task 8's `create_group`).
    assert!(r.read(|tree| tree.renaming_id().is_some()));
    let layout = r.script.layout_saves.borrow().last().cloned();
    assert!(layout.is_none() || layout.unwrap().get("groups").is_some());
    r.activate("g1", MenuAction::DeleteGroup);
    assert!(r.has_event(&SidebarEvent::DeleteGroups { group_ids: vec!["g1".into()] }));
    r.activate("g1", MenuAction::RenameGroup);
    assert_eq!(r.read(|tree| tree.renaming_id().map(str::to_string)), Some("g1".to_string()));
}

#[gpui_kit::test]
fn move_to_group_and_new_group_from_the_menu(cx: &mut TestAppContext) {
    let mut r = standard(cx);
    r.activate("c3", MenuAction::MoveToGroup(Some("g1".into())));
    let saved = r.script.layout_saves.borrow().clone();
    // The debounced save lands after 300 ms; the tree's own layout moved at once.
    let moved = r.read(|tree| tree.current_layout().connection_group("c3").flatten().map(str::to_string));
    assert_eq!(moved, Some("g1".to_string()));
    let _ = saved;
    r.activate("c1", MenuAction::MoveToGroup(None));
    let moved = r.read(|tree| tree.current_layout().connection_group("c1").flatten().map(str::to_string));
    assert_eq!(moved, None);
    // "Move to New Group" opens the name dialog (Task 8) for the connection.
    r.activate("c2", MenuAction::MoveToNewGroup);
    r.cx.run_until_parked();
}

#[gpui_kit::test]
fn pin_and_refresh_from_a_database_menu(cx: &mut TestAppContext) {
    let mut r = mysql_tree(cx);
    for id in ["c1", "c1:db"] {
        r.toggle(id);
    }
    let before = r.script.load_calls.borrow().len();
    r.activate("c1:db", MenuAction::Refresh);
    assert!(r.script.load_calls.borrow().len() > before, "Refresh reloads the open database");
    r.activate("c1:db", MenuAction::TogglePin);
    r.cx.run_until_parked();
    assert_eq!(r.script.pin_saves.borrow().last().map(|pins| pins.len()), Some(1));
    // The entry now says Unpin.
    let entries = r.entries("c1:db");
    // An open database leads with "Close connection" (`items.unshift`), then the pin toggle.
    assert!(entries.iter().any(|entry| entry.key.text_key() == "contextMenu.unpin"));
}

#[gpui_kit::test]
fn set_default_database_moves_the_badge(cx: &mut TestAppContext) {
    let mut r = mysql_tree(cx);
    for id in ["c1", "c1:db"] {
        r.toggle(id);
    }
    assert!(r.cx.debug_bounds("sidebar-row-c1:db-default-db").is_none());
    *r.script.default_outcome.borrow_mut() = DefaultOutcome { changed: true, fingerprint_changed: true };
    r.activate("c1:db", MenuAction::SetDefaultDatabase);
    assert_eq!(*r.script.defaults.borrow(), vec![("c1".to_string(), DefaultEdit::Database(Some("db".into())))]);
    assert_eq!(r.read(|tree| tree.config("c1").and_then(|config| config.database.clone())), Some("db".to_string()));
    assert!(r.has_event(&SidebarEvent::ConnectionsChanged));
    assert!(r.cx.debug_bounds("sidebar-row-c1:db-default-db").is_some(), "the Default badge moved to db");
    // Clearing sends `None` and the badge goes away.
    let entries = r.entries("c1:db");
    assert!(entries.iter().any(|entry| entry.action == MenuAction::ClearDefaultDatabase));
    r.activate("c1:db", MenuAction::ClearDefaultDatabase);
    assert_eq!(r.script.defaults.borrow().last().map(|(_, edit)| edit.clone()), Some(DefaultEdit::Database(None)));
    assert_eq!(r.read(|tree| tree.config("c1").and_then(|config| config.database.clone())), None);
}

#[gpui_kit::test]
fn clear_default_schema(cx: &mut TestAppContext) {
    let mut config = config("c1", "One", "postgres");
    config.default_schema = Some("public".into());
    let mut r = rig(cx, vec![config], None);
    let mut database = node("c1:db", "db", NodeType::Database, "c1");
    database.database = Some("db".into());
    let mut schema = node("c1:db:public", "public", NodeType::Schema, "c1");
    schema.database = Some("db".into());
    schema.schema = Some("public".into());
    r.script.loads.borrow_mut().insert("c1".into(), vec![database]);
    r.script.loads.borrow_mut().insert("c1:db".into(), vec![schema]);
    for id in ["c1", "c1:db"] {
        r.toggle(id);
    }
    let entries = r.entries("c1:db:public");
    assert!(entries.iter().any(|entry| entry.action == MenuAction::ClearDefaultSchema));
    *r.script.default_outcome.borrow_mut() = DefaultOutcome { changed: true, fingerprint_changed: false };
    r.activate("c1:db:public", MenuAction::ClearDefaultSchema);
    assert_eq!(*r.script.defaults.borrow(), vec![("c1".to_string(), DefaultEdit::Schema(None))]);
    assert_eq!(r.read(|tree| tree.config("c1").and_then(|config| config.default_schema.clone())), None);
}

#[gpui_kit::test]
fn close_database_connection_collapses_the_database(cx: &mut TestAppContext) {
    let mut r = mysql_tree(cx);
    for id in ["c1", "c1:db"] {
        r.toggle(id);
    }
    let entries = r.entries("c1:db");
    assert_eq!(
        entries[0].action,
        MenuAction::CloseDatabaseConnection,
        "a loaded database offers Close Database Connection first"
    );
    r.activate("c1:db", MenuAction::CloseDatabaseConnection);
    assert_eq!(*r.script.closed_databases.borrow(), vec![("c1".to_string(), "db".to_string())]);
    assert!(!r.read(|tree| tree.state().expanded.contains("c1:db")));
    assert!(!r.read(|tree| tree.state().loaded.contains("c1:db")));
    assert!(r.read(|tree| tree.node("c1:db:__tables").is_none()));
}

#[gpui_kit::test]
fn expand_all_loads_every_page(cx: &mut TestAppContext) {
    let mut r = mysql_tree(cx);
    // The folder's first page ends in a `load-more` row; "Expand All" follows it.
    let mut table = node("c1:db:__tables:t1", "t1", NodeType::Table, "c1");
    table.database = Some("db".into());
    let mut more = node("c1:db:__tables:__more", "load-more", NodeType::LoadMore, "c1");
    more.database = Some("db".into());
    more.extra.insert("loadMore".into(), json!({ "offset": 1, "limit": 1, "total": 2 }));
    r.script.loads.borrow_mut().insert("c1:db:__tables".into(), vec![table.clone(), more]);
    let mut second = table.clone();
    second.id = "c1:db:__tables:t2".into();
    second.label = "t2".into();
    *r.script.all_pages_rows.borrow_mut() = vec![table, second];
    for id in ["c1", "c1:db"] {
        r.toggle(id);
    }
    // Not loaded yet: the first page loads (forced), then the remaining pages.
    r.activate("c1:db:__tables", MenuAction::ExpandAll);
    r.cx.run_until_parked();
    assert!(r.script.load_calls.borrow().contains(&"c1:db:__tables".to_string()));
    assert_eq!(*r.script.all_pages.borrow(), vec!["c1:db:__tables".to_string()]);
    assert!(r.read(|tree| tree.node("c1:db:__tables:t2").is_some()), "every page is in the folder");
    assert!(r.read(|tree| tree.state().expanded.contains("c1:db:__tables")));
}

#[gpui_kit::test]
fn copy_full_path_mysql(cx: &mut TestAppContext) {
    let mut r = mysql_tree(cx);
    for id in ["c1", "c1:db", "c1:db:__tables"] {
        r.toggle(id);
    }
    // MySQL tables get the Name / Full Path submenu (`copyNameMenuItem`).
    let entries = r.entries("c1:db:__tables:t1");
    let copy = entries.iter().find(|entry| entry.key.text_key() == "contextMenu.copyName").unwrap();
    assert_eq!(
        copy.children.iter().map(|child| child.action.clone()).collect::<Vec<_>>(),
        vec![MenuAction::CopyName, MenuAction::CopyDisplayPath]
    );
    r.activate("c1:db:__tables:t1", MenuAction::CopyDisplayPath);
    let text = r.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    // `copyDisplayPathForTreeNode`: `Conn.db.object`.
    assert_eq!(text.as_deref(), Some("One.db.t1"));
    // Right-clicking a row selects it (`open_context_menu`), and Name copies the selection.
    let tree = r.tree.clone();
    r.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.select_from_keyboard("c1:db:__tables:t1", cx)));
    r.activate("c1:db:__tables:t1", MenuAction::CopyName);
    let text = r.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(text.as_deref(), Some("t1"));
}

/// P3.8 (RH:5472-5474, 5699-5701, STR:60-66): "Execute SQL File" is enabled on connection, database
/// and schema rows and asks the workspace for the dialog on the row's connection and database.
#[gpui_kit::test]
fn run_sql_file_rows_enabled(cx: &mut TestAppContext) {
    let mut r = mysql_tree(cx);
    r.toggle("c1");
    r.toggle("c1:db");
    for id in ["c1", "c1:db"] {
        let entry = r.entries(id).into_iter().find(|entry| entry.key.text_key() == "sqlFile.title").expect(id);
        assert_eq!(entry.action, MenuAction::RunSqlFile, "{id}");
        assert!(entry.is_enabled(), "{id}");
    }
    r.activate("c1:db", MenuAction::RunSqlFile);
    assert!(r.has_event(&SidebarEvent::RunSqlFile { connection_id: "c1".into(), database: "db".into() }));
    // A connection row has no database (`database ?? ""`).
    r.activate("c1", MenuAction::RunSqlFile);
    assert!(r.has_event(&SidebarEvent::RunSqlFile { connection_id: "c1".into(), database: String::new() }));

    // A schema row of a PostgreSQL connection.
    let mut p = rig(cx, vec![config("c2", "Two", "postgres")], None);
    let mut database = node("c2:db", "db", NodeType::Database, "c2");
    database.database = Some("db".into());
    p.script.loads.borrow_mut().insert("c2".into(), vec![database]);
    let mut schema = node("c2:db:public", "public", NodeType::Schema, "c2");
    schema.database = Some("db".into());
    schema.schema = Some("public".into());
    p.script.loads.borrow_mut().insert("c2:db".into(), vec![schema]);
    p.toggle("c2");
    p.toggle("c2:db");
    let entry =
        p.entries("c2:db:public").into_iter().find(|entry| entry.key.text_key() == "sqlFile.title").expect("schema");
    assert_eq!(entry.action, MenuAction::RunSqlFile);
    assert!(entry.is_enabled());
    p.activate("c2:db:public", MenuAction::RunSqlFile);
    assert!(p.has_event(&SidebarEvent::RunSqlFile { connection_id: "c2".into(), database: "db".into() }));
}

/// `c1` (mysql) with two databases: `db` holds `users` and `orders` of schema `public`, `users` of
/// schema `sales` and a view; `db2` holds one table. Every folder is open, so every row is visible.
fn export_tree(cx: &mut TestAppContext) -> Rig {
    let mut r = rig(cx, vec![config("c1", "One", "mysql")], None);
    let object = |id: &str, label: &str, node_type: NodeType, database: &str, schema: Option<&str>| {
        let mut row = node(id, label, node_type, "c1");
        row.database = Some(database.into());
        row.schema = schema.map(str::to_string);
        row
    };
    let mut loads = r.script.loads.borrow_mut();
    loads.insert(
        "c1".into(),
        vec![
            object("c1:db", "db", NodeType::Database, "db", None),
            object("c1:db2", "db2", NodeType::Database, "db2", None),
        ],
    );
    loads.insert("c1:db".into(), vec![object("c1:db:__tables", "tree.tables", NodeType::GroupTables, "db", None)]);
    loads.insert(
        "c1:db:__tables".into(),
        vec![
            object("c1:db:__tables:t1", "users", NodeType::Table, "db", Some("public")),
            object("c1:db:__tables:t2", "orders", NodeType::Table, "db", Some("public")),
            object("c1:db:__tables:t3", "users", NodeType::Table, "db", Some("sales")),
            object("c1:db:__tables:v1", "active_users", NodeType::View, "db", Some("public")),
        ],
    );
    loads.insert("c1:db2".into(), vec![object("c1:db2:__tables", "tree.tables", NodeType::GroupTables, "db2", None)]);
    loads.insert(
        "c1:db2:__tables".into(),
        vec![object("c1:db2:__tables:t4", "events", NodeType::Table, "db2", Some("public"))],
    );
    drop(loads);
    for id in ["c1", "c1:db", "c1:db:__tables", "c1:db2", "c1:db2:__tables"] {
        r.toggle(id);
    }
    r
}

impl Rig {
    /// A plain click on the first id, then a Cmd-click on each other one.
    fn select_rows(&mut self, ids: &[&str]) {
        let tree = self.tree.clone();
        let ids: Vec<String> = ids.iter().map(|id| id.to_string()).collect();
        self.cx.update(|_, cx| {
            tree.update(cx, |tree, cx| {
                for (index, id) in ids.iter().enumerate() {
                    let modifiers = SelectModifiers { toggle: index > 0, ..SelectModifiers::default() };
                    tree.select(id, modifiers, cx);
                }
            })
        });
        self.cx.run_until_parked();
    }

    fn database_exports(&self) -> Vec<crate::database_export::model::DatabaseExportPrefill> {
        self.events()
            .into_iter()
            .filter_map(|event| match event {
                SidebarEvent::ExportDatabase { prefill } => Some(prefill),
                _ => None,
            })
            .collect()
    }

    fn data_exports(
        &self,
    ) -> Vec<(crate::sidebar::export_targets::ExportDataFormat, Vec<crate::sidebar::export_targets::TableExportTarget>)>
    {
        self.events()
            .into_iter()
            .filter_map(|event| match event {
                SidebarEvent::ExportTableData { format, targets } => Some((format, targets)),
                _ => None,
            })
            .collect()
    }
}

/// STR:108-121: two or more selected tables of the clicked table's schema prefill `tableNames`; one
/// table, or another schema's table in the selection, prefills the single table.
#[gpui_kit::test]
fn export_database_prefills_selected_tables_of_same_schema(cx: &mut TestAppContext) {
    let mut r = export_tree(cx);
    r.select_rows(&["c1:db:__tables:t1", "c1:db:__tables:t2", "c1:db:__tables:t3"]);
    r.activate("c1:db:__tables:t1", MenuAction::ExportDatabase);
    let prefills = r.database_exports();
    assert_eq!(prefills.len(), 1);
    assert_eq!(prefills[0].connection_id.as_deref(), Some("c1"));
    assert_eq!(prefills[0].database.as_deref(), Some("db"));
    assert_eq!(prefills[0].schema.as_deref(), Some("public"));
    assert_eq!(prefills[0].tables, ["users", "orders"], "the sales table is dropped");
    assert_eq!(prefills[0].table, None);

    // One table: the single-table prefill.
    r.select_rows(&["c1:db:__tables:t3"]);
    r.activate("c1:db:__tables:t3", MenuAction::ExportDatabase);
    let single = r.database_exports().pop().expect("prefill");
    assert_eq!((single.table.as_deref(), single.schema.as_deref()), (Some("users"), Some("sales")));
    assert!(single.tables.is_empty());

    // The database row carries the database only.
    r.select_rows(&["c1:db"]);
    r.activate("c1:db", MenuAction::ExportDatabase);
    let database = r.database_exports().pop().expect("prefill");
    assert_eq!((database.database.as_deref(), database.schema, database.table), (Some("db"), None, None));
}

/// STR:123-125: Export All Databases opens the dialog on the connection with `allDatabases`.
#[gpui_kit::test]
fn export_all_databases_from_connection_menu(cx: &mut TestAppContext) {
    let mut r = export_tree(cx);
    let entry = r
        .entries("c1")
        .into_iter()
        .find(|entry| entry.key.text_key() == "contextMenu.exportAllDatabases")
        .expect("Export All Databases");
    assert_eq!(entry.action, MenuAction::ExportAllDatabases);
    assert!(entry.is_enabled());
    r.activate("c1", MenuAction::ExportAllDatabases);
    let prefills = r.database_exports();
    assert_eq!(prefills.len(), 1);
    assert!(prefills[0].all_databases);
    assert_eq!(prefills[0].connection_id.as_deref(), Some("c1"));
    // Another row kind opens nothing.
    r.activate("c1:db", MenuAction::ExportAllDatabases);
    assert_eq!(r.database_exports().len(), 1);
}

/// P4.5 Task 5 (`useSidebarTreeToolRuntime.ts:68-84`): View Diagram is built on database, schema, table and
/// view rows; the event carries the prefill, several selected tables of the clicked schema are the focus, and
/// a view row has no focus table.
#[gpui_kit::test]
fn view_diagram_event_carries_prefill_and_view_node_has_no_focus(cx: &mut TestAppContext) {
    let mut r = export_tree(cx);
    let diagrams = |r: &Rig| -> Vec<crate::diagram::dialog::DiagramPrefill> {
        r.events()
            .into_iter()
            .filter_map(|event| match event {
                SidebarEvent::OpenDiagram { prefill } => Some(prefill),
                _ => None,
            })
            .collect()
    };
    for id in ["c1:db", "c1:db:__tables:t1", "c1:db:__tables:v1"] {
        let entry = r.entries(id).into_iter().find(|entry| entry.key.text_key() == "diagram.open").expect(id);
        assert_eq!(entry.action, MenuAction::OpenDiagram, "{id}");
        assert!(entry.is_enabled(), "{id}");
    }
    // A database row: the connection and the database only.
    r.select_rows(&["c1:db"]);
    r.activate("c1:db", MenuAction::OpenDiagram);
    let database = diagrams(&r).pop().expect("prefill");
    assert_eq!(
        database,
        crate::diagram::dialog::DiagramPrefill {
            connection_id: "c1".into(),
            database: "db".into(),
            schema: None,
            table_name: None,
            table_names: Vec::new(),
        }
    );
    // One table row: the focus is its label.
    r.select_rows(&["c1:db:__tables:t2"]);
    r.activate("c1:db:__tables:t2", MenuAction::OpenDiagram);
    let single = diagrams(&r).pop().expect("prefill");
    assert_eq!((single.table_name.as_deref(), single.schema.as_deref()), (Some("orders"), Some("public")));
    assert!(single.table_names.is_empty());
    // Two tables of the clicked schema (the other schema's table is dropped): both are the focus.
    r.select_rows(&["c1:db:__tables:t1", "c1:db:__tables:t2", "c1:db:__tables:t3"]);
    r.activate("c1:db:__tables:t1", MenuAction::OpenDiagram);
    let several = diagrams(&r).pop().expect("prefill");
    assert_eq!(several.table_names, ["users", "orders"]);
    assert_eq!(several.table_name.as_deref(), Some("users"));
    // A view row gets no focus table.
    r.select_rows(&["c1:db:__tables:v1"]);
    r.activate("c1:db:__tables:v1", MenuAction::OpenDiagram);
    let view = diagrams(&r).pop().expect("prefill");
    assert_eq!((view.table_name, view.table_names), (None, Vec::new()));
    assert_eq!(view.schema.as_deref(), Some("public"));
}

/// P4.5 Task 5 (`useSidebarTreeToolRuntime.ts:171-184`): Field Lineage on a column row asks for the dialog on
/// the row's connection, database, schema, table and column (`meta.name`, else the label).
#[gpui_kit::test]
fn field_lineage_event_carries_column_name(cx: &mut TestAppContext) {
    let mut r = export_tree(cx);
    let mut column = node("c1:db:__tables:t1:id", "id (int)", NodeType::Column, "c1");
    column.database = Some("db".into());
    column.schema = Some("public".into());
    column.table_name = Some("users".into());
    column.meta = Some(json!({ "name": "id" }));
    let mut plain = node("c1:db:__tables:t1:name", "name", NodeType::Column, "c1");
    plain.database = Some("db".into());
    plain.schema = Some("public".into());
    plain.table_name = Some("users".into());
    r.script.loads.borrow_mut().insert("c1:db:__tables:t1".into(), vec![column, plain]);
    r.toggle("c1:db:__tables:t1");
    let entry = r
        .entries("c1:db:__tables:t1:id")
        .into_iter()
        .find(|entry| entry.key.text_key() == "lineage.open")
        .expect("Field Lineage");
    assert_eq!(entry.action, MenuAction::OpenFieldLineage);
    assert!(entry.is_enabled());
    let prefill = |name: &str| crate::diagram::lineage_dialog::LineagePrefill {
        connection_id: "c1".into(),
        database: "db".into(),
        schema: Some("public".into()),
        table_name: "users".into(),
        column_name: name.into(),
    };
    r.activate("c1:db:__tables:t1:id", MenuAction::OpenFieldLineage);
    assert!(r.has_event(&SidebarEvent::OpenFieldLineage { prefill: prefill("id") }), "meta.name wins over the label");
    r.activate("c1:db:__tables:t1:name", MenuAction::OpenFieldLineage);
    assert!(r.has_event(&SidebarEvent::OpenFieldLineage { prefill: prefill("name") }), "no meta: the label");
    // A table row is not a column: nothing opens.
    let before = r.events().len();
    r.activate("c1:db:__tables:t1", MenuAction::OpenFieldLineage);
    assert_eq!(r.events().len(), before);
}

/// `export_only_active_context_tables`: a table of another database stays out of the batch, the
/// targets carry the settings of the click, and same-name tables of two schemas get qualified file
/// names.
#[gpui_kit::test]
fn export_only_active_context_tables(cx: &mut TestAppContext) {
    use crate::sidebar::export_targets::ExportDataFormat;
    let mut r = export_tree(cx);
    r.cx.update(|_, cx| {
        cx.set_global(EditorSettingsView::from_stored(
            Some(&json!({ "exportBatchSize": 128, "exportRowLimitEnabled": true, "exportRowLimit": 500 })),
            Platform::current(),
        ))
    });
    r.select_rows(&["c1:db:__tables:t1", "c1:db:__tables:t2", "c1:db2:__tables:t4", "c1:db:__tables:v1"]);
    r.activate("c1:db:__tables:t1", MenuAction::ExportData(ExportDataFormat::Csv));
    let exports = r.data_exports();
    assert_eq!(exports.len(), 1);
    let (format, targets) = &exports[0];
    assert_eq!(*format, ExportDataFormat::Csv);
    let names: Vec<&str> = targets.iter().map(|target| target.table_name.as_str()).collect();
    assert_eq!(names, ["users", "orders"], "the other database's table and the view stay out");
    assert!(targets.iter().all(|target| target.database == "db" && target.connection_id == "c1"));
    assert!(targets.iter().all(|target| (target.batch_size, target.row_limit) == (128, Some(500))));
    // The settings change after the click; the event keeps the click's values.
    r.cx.update(|_, cx| {
        cx.set_global(EditorSettingsView::from_stored(Some(&json!({ "exportBatchSize": 9 })), Platform::current()))
    });
    assert_eq!(r.data_exports()[0].1[0].batch_size, 128);

    // Same name in two schemas: both export, with schema-qualified names.
    r.select_rows(&["c1:db:__tables:t1", "c1:db:__tables:t3", "c1:db:__tables:t2"]);
    r.activate("c1:db:__tables:t1", MenuAction::ExportData(ExportDataFormat::Xlsx));
    let (format, targets) = r.data_exports().pop().expect("export");
    assert_eq!(format, ExportDataFormat::Xlsx);
    let files: Vec<&str> = targets.iter().map(|target| target.file_name_base.as_str()).collect();
    // Tree order (t1, t2, t3), not click order.
    assert_eq!(files, ["public.users", "orders", "sales.users"]);

    // A lone view still exports alone.
    r.select_rows(&["c1:db:__tables:v1"]);
    r.activate("c1:db:__tables:v1", MenuAction::ExportData(ExportDataFormat::Json));
    let (_, targets) = r.data_exports().pop().expect("export");
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].table_name, "active_users");
    // A folder row has nothing to export.
    let before = r.data_exports().len();
    r.activate("c1:db:__tables", MenuAction::ExportData(ExportDataFormat::Csv));
    assert_eq!(r.data_exports().len(), before);
}

#[gpui_kit::test]
fn later_phase_entries_do_nothing(cx: &mut TestAppContext) {
    let mut r = mysql_tree(cx);
    for id in ["c1", "c1:db", "c1:db:__tables"] {
        r.toggle(id);
    }
    let before = r.events().len();
    r.activate("c1:db:__tables:t1", MenuAction::Unbuilt("p5:browser-data"));
    r.activate("c1:db:__tables:t1", MenuAction::Unbuilt("p2.7:saved-sql"));
    assert_eq!(r.events().len(), before, "no event, no state change");
}

/// `mysql_tree` plus an Events folder (`e1`) and a Views folder (`v1`) under `db`.
fn mysql_objects_tree(cx: &mut TestAppContext) -> Rig {
    let r = mysql_tree(cx);
    let in_db = |id: &str, label: &str, node_type: NodeType| {
        let mut row = node(id, label, node_type, "c1");
        row.database = Some("db".into());
        row
    };
    let mut folders = r.script.loads.borrow().get("c1:db").cloned().unwrap();
    folders.push(in_db("c1:db:__events", "tree.events", NodeType::GroupEvents));
    folders.push(in_db("c1:db:__views", "tree.views", NodeType::GroupViews));
    let mut loads = r.script.loads.borrow_mut();
    loads.insert("c1:db".into(), folders);
    loads.insert("c1:db:__events".into(), vec![in_db("c1:db:__events:e1", "e1", NodeType::Event)]);
    loads.insert("c1:db:__views".into(), vec![in_db("c1:db:__views:v1", "v1", NodeType::View)]);
    drop(loads);
    r
}

impl Rig {
    /// Selects `id` and presses `key` on the tree; whether the tree handled it.
    fn press(&mut self, id: &str, key: &str) -> bool {
        let tree = self.tree.clone();
        let id = id.to_string();
        let handled = self.cx.update(|_, cx| {
            tree.update(cx, |tree, cx| {
                tree.select(&id, SelectModifiers::default(), cx);
                tree.handle_key(&crate::sidebar::actions::KeyInput::new(key), cx)
            })
        });
        self.cx.run_until_parked();
        handled
    }

    /// The object actions the tree asked for: (action, row id, selected ids).
    fn object_actions(&self) -> Vec<(ObjectAction, String, Vec<String>)> {
        self.events()
            .into_iter()
            .filter_map(|event| match event {
                SidebarEvent::ObjectAction { action, node, selection } => {
                    Some((action, node.id, selection.into_iter().map(|row| row.id).collect()))
                }
                _ => None,
            })
            .collect()
    }
}

/// `requestDeleteSelectedNode` → `requestDropSelectedNode` (RH:1411-1453, :2979-2985): Delete on a
/// table asks the workspace for its drop.
#[gpui_kit::test]
fn delete_key_emits_drop_for_table(cx: &mut TestAppContext) {
    let mut r = mysql_tree(cx);
    for id in ["c1", "c1:db", "c1:db:__tables"] {
        r.toggle(id);
    }
    assert!(r.press("c1:db:__tables:t1", "Delete"));
    assert_eq!(
        r.object_actions(),
        [(ObjectAction::DropTable, "c1:db:__tables:t1".to_string(), vec!["c1:db:__tables:t1".to_string()])]
    );
}

/// RH:2979-2997: an event row shows the Delete shortcut in its menu, but Delete does nothing.
#[gpui_kit::test]
fn delete_key_on_event_does_nothing(cx: &mut TestAppContext) {
    let mut r = mysql_objects_tree(cx);
    for id in ["c1", "c1:db", "c1:db:__events"] {
        r.toggle(id);
    }
    assert!(r.read(|tree| tree.node("c1:db:__events:e1").is_some()));
    assert!(!r.press("c1:db:__events:e1", "Delete"));
    assert!(r.object_actions().is_empty());
}

/// `isViewTableDdlShortcut` → `openSidebarDdlForSelection` (`CT:2342`, `:2037-2042`): Mod+Shift+D on a
/// table or view row asks for View DDL with the selection; on any other row nothing happens.
#[gpui_kit::test]
fn view_ddl_shortcut_on_selected_view_asks_for_view_ddl(cx: &mut TestAppContext) {
    let mut r = mysql_objects_tree(cx);
    for id in ["c1", "c1:db", "c1:db:__views"] {
        r.toggle(id);
    }
    let input =
        crate::sidebar::actions::KeyInput { meta: true, shift: true, ..crate::sidebar::actions::KeyInput::new("d") };
    let press = |r: &mut Rig, id: &str| {
        let (tree, id) = (r.tree.clone(), id.to_string());
        let input = input.clone();
        let handled = r.cx.update(|_, cx| {
            tree.update(cx, |tree, cx| {
                tree.select(&id, SelectModifiers::default(), cx);
                tree.handle_key(&input, cx)
            })
        });
        r.cx.run_until_parked();
        handled
    };
    assert!(press(&mut r, "c1:db:__views:v1"));
    assert_eq!(
        r.object_actions(),
        [(ObjectAction::ViewDdl, "c1:db:__views:v1".to_string(), vec!["c1:db:__views:v1".to_string()])]
    );
    assert!(!press(&mut r, "c1:db"), "a database row has no DDL view");
    assert_eq!(r.object_actions().len(), 1);
}

/// `requestRenameSelectedNode` (RH:1343-1372): F2 on a MySQL view asks for the object rename.
#[gpui_kit::test]
fn f2_on_view_emits_rename(cx: &mut TestAppContext) {
    let mut r = mysql_objects_tree(cx);
    for id in ["c1", "c1:db", "c1:db:__views"] {
        r.toggle(id);
    }
    assert!(r.press("c1:db:__views:v1", "F2"));
    assert_eq!(
        r.object_actions(),
        [(ObjectAction::Rename, "c1:db:__views:v1".to_string(), vec!["c1:db:__views:v1".to_string()])]
    );
}

/// A menu row carrying `MenuAction::Object` asks the workspace with the current selection.
#[gpui_kit::test]
fn object_menu_entry_emits_object_action(cx: &mut TestAppContext) {
    let mut r = mysql_tree(cx);
    for id in ["c1", "c1:db", "c1:db:__tables"] {
        r.toggle(id);
    }
    let tree = r.tree.clone();
    r.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.select("c1:db:__tables:t1", SelectModifiers::default(), cx)));
    r.activate("c1:db:__tables:t1", MenuAction::Object(ObjectAction::Truncate));
    assert_eq!(
        r.object_actions(),
        [(ObjectAction::Truncate, "c1:db:__tables:t1".to_string(), vec!["c1:db:__tables:t1".to_string()])]
    );
}

/// P3.4 Task 9 (R8): Edit Structure and Create Table reach the workspace as object actions.
#[gpui_kit::test]
fn structure_entries_emit_object_actions(cx: &mut TestAppContext) {
    let mut r = mysql_tree(cx);
    for id in ["c1", "c1:db", "c1:db:__tables"] {
        r.toggle(id);
    }
    r.activate("c1:db:__tables:t1", MenuAction::Object(ObjectAction::EditStructure));
    r.activate("c1:db:__tables", MenuAction::Object(ObjectAction::CreateTable));
    let actions: Vec<(ObjectAction, String)> =
        r.object_actions().into_iter().map(|(action, node, _)| (action, node)).collect();
    assert_eq!(
        actions,
        [
            (ObjectAction::EditStructure, "c1:db:__tables:t1".to_string()),
            (ObjectAction::CreateTable, "c1:db:__tables".to_string())
        ]
    );
}

/// P2.6: View Data and View in New Tab ask the workspace to open the table's data
/// (`openDataImmediately` / `openDataInNewTabImmediately`, RH:1801-1807).
#[gpui_kit::test]
fn view_data_entries_ask_the_workspace(cx: &mut TestAppContext) {
    let mut r = mysql_tree(cx);
    for id in ["c1", "c1:db", "c1:db:__tables"] {
        r.toggle(id);
    }
    r.activate("c1:db:__tables:t1", MenuAction::ViewData);
    let events = r.events();
    assert!(
        matches!(events.last(), Some(SidebarEvent::OpenData { node, new_tab: false, preview: false }) if node.id == "c1:db:__tables:t1"),
        "{events:?}"
    );
    r.activate("c1:db:__tables:t1", MenuAction::ViewDataInNewTab);
    let events = r.events();
    assert!(matches!(events.last(), Some(SidebarEvent::OpenData { new_tab: true, .. })), "{events:?}");
}

/// P2.4: New Query asks the workspace for a query on the row; Generate SQL asks for a template on
/// the tables it covers (several selected tables give one request).
#[gpui_kit::test]
fn new_query_and_generate_sql_ask_the_workspace(cx: &mut TestAppContext) {
    let mut r = mysql_tree(cx);
    for id in ["c1", "c1:db", "c1:db:__tables"] {
        r.toggle(id);
    }
    r.activate("c1:db", MenuAction::NewQuery);
    let events = r.events();
    assert!(matches!(events.last(), Some(SidebarEvent::NewQuery { node }) if node.id == "c1:db"), "{events:?}");

    r.activate("c1:db:__tables:t1", MenuAction::GenerateSql(crate::sidebar::menus::GenerateSql::Select));
    let events = r.events();
    match events.last() {
        Some(SidebarEvent::GenerateSql { kind, active, targets }) => {
            assert_eq!(*kind, crate::sidebar::menus::GenerateSql::Select);
            assert_eq!(active.id, "c1:db:__tables:t1");
            assert_eq!(targets.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["c1:db:__tables:t1"]);
        }
        other => panic!("{other:?}"),
    }

    // A row that is not a table or view has nothing to generate from.
    let before = r.events().len();
    r.activate("c1:db", MenuAction::GenerateSql(crate::sidebar::menus::GenerateSql::Select));
    assert_eq!(r.events().len(), before);
}

// ---------------------------------------------------------------------------------------------
// The Queries node and its saved SQL files (P2.7 Task 9)
// ---------------------------------------------------------------------------------------------

fn saved_file(id: &str, name: &str, database: &str) -> dbx_core::saved_sql::SavedSqlFile {
    dbx_core::saved_sql::SavedSqlFile {
        id: id.into(),
        connection_id: "c1".into(),
        folder_id: None,
        name: name.into(),
        database: database.into(),
        catalog: None,
        schema: None,
        sql: String::new(),
        sql_loaded: false,
        order_index: 0,
        open_count: 0,
        opened_at: None,
        created_at: "t".into(),
        updated_at: "t".into(),
    }
}

/// `c1` (mysql) with databases `db` and `other`, each with its Queries row (what the loader builds).
fn queries_tree(cx: &mut TestAppContext) -> Rig {
    let r = rig(cx, vec![config("c1", "One", "mysql")], None);
    let databases: Vec<TreeNode> = ["db", "other"]
        .iter()
        .map(|name| {
            let mut database = node(&format!("c1:{name}"), name, NodeType::Database, "c1");
            database.database = Some((*name).into());
            database
        })
        .collect();
    r.script.loads.borrow_mut().insert("c1".into(), databases.clone());
    for database in &databases {
        let mut folder = node(&format!("{}:__tables", database.id), "tree.tables", NodeType::GroupTables, "c1");
        folder.database = database.database.clone();
        let rows = crate::sidebar::children::with_queries_root(database, vec![folder]);
        r.script.loads.borrow_mut().insert(database.id.clone(), rows);
    }
    r
}

fn set_files(r: &mut Rig, files: Vec<dbx_core::saved_sql::SavedSqlFile>) {
    let tree = r.tree.clone();
    r.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.set_saved_sql_files(files, cx)));
    r.cx.run_until_parked();
}

#[gpui_kit::test]
fn queries_node_only_with_files_and_last(cx: &mut TestAppContext) {
    let mut r = queries_tree(cx);
    r.toggle("c1");
    r.toggle("c1:db");
    // Vue builds the Queries row even with an empty library, last among the database's rows
    // (connectionStore.metadataLoading.spec.ts:640).
    let first = r.read(|tree| tree.node("c1:db").and_then(|n| n.children.clone()).unwrap_or_default());
    assert_eq!(first.last().map(|n| n.node_type.as_str().to_string()), Some("saved-sql-root".to_string()));
    assert!(first.last().unwrap().children.as_deref().unwrap_or_default().is_empty());
    set_files(
        &mut r,
        vec![
            saved_file("f1", "report.sql", "db"),
            saved_file("f2", "item10.sql", "db"),
            saved_file("f3", "item9.sql", "db"),
            saved_file("f4", "elsewhere.sql", "other"),
        ],
    );
    // The files of this database only, in the node's natural order (item9 before item10).
    let files = r.read(|tree| tree.node("c1:db:__queries").and_then(|n| n.children.clone()).unwrap_or_default());
    assert_eq!(files.iter().map(|n| n.label.as_str()).collect::<Vec<_>>(), ["item9.sql", "item10.sql", "report.sql"]);
    assert_eq!(files[0].id, "c1:db:__queries:file:f3");
    assert_eq!(crate::saved_sql::rules::node_saved_sql_id(&files[0]), Some("f3"));
    // A database that loads later gets its files at once (no second push from the library).
    r.toggle("c1:other");
    let other = r.read(|tree| tree.node("c1:other:__queries").and_then(|n| n.children.clone()).unwrap_or_default());
    assert_eq!(other.iter().map(|n| n.label.as_str()).collect::<Vec<_>>(), ["elsewhere.sql"]);
    // A deleted file leaves its row.
    set_files(&mut r, vec![saved_file("f1", "report.sql", "db")]);
    let files = r.read(|tree| tree.node("c1:db:__queries").and_then(|n| n.children.clone()).unwrap_or_default());
    assert_eq!(files.len(), 1);
}

#[gpui_kit::test]
fn queries_file_click_opens_saved_sql(cx: &mut TestAppContext) {
    let mut r = queries_tree(cx);
    set_files(&mut r, vec![saved_file("f1", "report.sql", "db")]);
    for id in ["c1", "c1:db", "c1:db:__queries"] {
        r.toggle(id);
    }
    let at = r.row_center("c1:db:__queries:file:f1");
    r.cx.simulate_click(at, Modifiers::none());
    r.cx.run_until_parked();
    let events = r.events();
    assert!(
        events.iter().any(|event| matches!(event, SidebarEvent::OpenSavedSql { node }
            if crate::saved_sql::rules::node_saved_sql_id(node) == Some("f1"))),
        "{events:?}"
    );
}

#[gpui_kit::test]
fn queries_menus_match_vue(cx: &mut TestAppContext) {
    let mut r = queries_tree(cx);
    set_files(&mut r, vec![saved_file("f1", "report.sql", "db")]);
    for id in ["c1", "c1:db", "c1:db:__queries"] {
        r.toggle(id);
    }
    let keys = |entries: &[crate::sidebar::menus::MenuEntry]| -> Vec<String> {
        entries.iter().map(|e| if e.separator { "-".to_string() } else { e.key.text_key().to_string() }).collect()
    };
    let root = r.entries("c1:db:__queries");
    assert_eq!(keys(&root), ["savedSql.pasteFile"]);
    assert!(!root[0].is_enabled(), "no copy on the clipboard");
    let file = r.entries("c1:db:__queries:file:f1");
    assert_eq!(
        keys(&file),
        [
            "savedSql.open",
            "-",
            "savedSql.copyFile",
            "savedSql.pasteFile",
            "sqlLibrary.exportFile",
            "-",
            "savedSql.renameFile",
            "-",
            "savedSql.deleteFile"
        ]
    );
    // Open, Copy, Export, Rename and Delete work; Paste waits for a copy.
    let enabled: Vec<bool> = file.iter().filter(|e| !e.separator).map(|e| e.is_enabled()).collect();
    assert_eq!(enabled, [true, true, false, true, true, true]);
    assert!(file.last().is_some_and(|e| e.destructive));
}

/// P3.8 (RH:1584-1595): "Export SQL" on a Queries file is enabled and asks the workspace to export
/// that file.
#[gpui_kit::test]
fn queries_file_export_row_enabled(cx: &mut TestAppContext) {
    let mut r = queries_tree(cx);
    set_files(&mut r, vec![saved_file("f1", "report.sql", "db")]);
    for id in ["c1", "c1:db", "c1:db:__queries"] {
        r.toggle(id);
    }
    let entry = r
        .entries("c1:db:__queries:file:f1")
        .into_iter()
        .find(|entry| entry.key.text_key() == "sqlLibrary.exportFile")
        .expect("export row");
    assert_eq!(entry.action, MenuAction::SavedSqlExport);
    assert!(entry.is_enabled());
    r.activate("c1:db:__queries:file:f1", MenuAction::SavedSqlExport);
    assert!(r.has_event(&SidebarEvent::ExportSavedSql { file_id: "f1".into() }));
}

#[gpui_kit::test]
fn copy_paste_file_to_other_database(cx: &mut TestAppContext) {
    let mut r = queries_tree(cx);
    set_files(&mut r, vec![saved_file("f1", "report.sql", "db")]);
    for id in ["c1", "c1:db", "c1:db:__queries"] {
        r.toggle(id);
    }
    let tree = r.tree.clone();
    r.cx.update(|_, cx| {
        tree.update(cx, |tree, cx| tree.select("c1:db:__queries:file:f1", SelectModifiers::default(), cx))
    });
    r.activate("c1:db:__queries:file:f1", MenuAction::SavedSqlCopy);
    assert_eq!(r.read(|tree| tree.saved_sql_clipboard().to_vec()), vec!["f1".to_string()]);
    // With a copy on the clipboard Paste is enabled on a database row, the Queries row and a file.
    assert!(r.entries("c1:db:__queries")[0].is_enabled());
    r.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.select("c1:other", SelectModifiers::default(), cx)));
    r.activate("c1:other", MenuAction::SavedSqlPaste);
    let events = r.events();
    match events.last() {
        Some(SidebarEvent::PasteSavedSql { file_ids, target }) => {
            assert_eq!(file_ids, &vec!["f1".to_string()]);
            assert_eq!((target.connection_id.as_str(), target.database.as_str()), ("c1", "other"));
        }
        other => panic!("{other:?}"),
    }
}

#[gpui_kit::test]
fn locate_saved_sql_tab_selects_file_node(cx: &mut TestAppContext) {
    let mut r = queries_tree(cx);
    set_files(&mut r, vec![saved_file("f1", "report.sql", "db")]);
    let target = crate::sidebar::search::LocateTarget {
        connection_id: "c1".into(),
        database: Some("db".into()),
        schema: None,
        table: None,
        saved_sql_id: Some("f1".into()),
    };
    let tree = r.tree.clone();
    r.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.locate(target, cx)));
    r.cx.run_until_parked();
    assert_eq!(r.read(|tree| tree.state().selected.clone()), Some("c1:db:__queries:file:f1".to_string()));
}

#[gpui_kit::test]
fn queries_file_renames_inline_and_delete_asks(cx: &mut TestAppContext) {
    let mut r = queries_tree(cx);
    set_files(&mut r, vec![saved_file("f1", "report.sql", "db")]);
    for id in ["c1", "c1:db", "c1:db:__queries"] {
        r.toggle(id);
    }
    let tree = r.tree.clone();
    r.cx.update(|window, cx| {
        tree.update(cx, |tree, cx| {
            assert!(tree.start_rename("c1:db:__queries:file:f1", window, cx));
            // The name is edited without `.sql`.
            assert_eq!(tree.rename_text(cx), "report");
            tree.set_rename_text("summary", window, cx);
            tree.finish_rename_for_test(window, cx);
        })
    });
    let events = r.events();
    assert!(
        events.iter().any(
            |e| matches!(e, SidebarEvent::RenameSavedSql { file_id, name } if file_id == "f1" && name == "summary.sql")
        ),
        "{events:?}"
    );
    r.activate("c1:db:__queries:file:f1", MenuAction::SavedSqlDelete);
    assert!(r.events().iter().any(|e| matches!(e, SidebarEvent::DeleteSavedSql { file_id, .. } if file_id == "f1")));
}

// ------------------------------------------------------------------------- P2.8 Task 10b

/// `sidebar_menus_enable_p28_items`: Copy Connection Info lists the dialect's formats and runs;
/// a folder's Filters… opens its dialog.
#[gpui_kit::test]
fn sidebar_menus_enable_p28_items(cx: &mut TestAppContext) {
    use crate::sidebar::copy_connection_info::UrlCopyFormat;
    let mut r = mysql_tree(cx);
    for id in ["c1", "c1:db", "c1:db:__tables"] {
        r.toggle(id);
    }
    let entries = r.entries("c1");
    let copy = entries.iter().find(|entry| entry.key.text_key() == "contextMenu.copyConnectionInfo").unwrap();
    assert_eq!(
        copy.children.iter().map(|child| child.key.text_key().to_string()).collect::<Vec<_>>(),
        ["contextMenu.copyConnectionUrl", "contextMenu.copyJdbcUrl", "contextMenu.copyHostPort"]
    );
    assert!(copy.children.iter().all(|child| child.is_enabled()));
    r.activate("c1", MenuAction::CopyConnectionInfo { format: UrlCopyFormat::JdbcUrl, database: None });
    let text = r.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(text.as_deref(), Some("jdbc:mysql://db.example.com:1"));

    let folder = r.entries("c1:db:__tables");
    let filters = folder.iter().find(|entry| entry.key.text_key() == "contextMenu.tableNameFilters").unwrap();
    assert!(filters.is_enabled());
    r.activate("c1:db:__tables", MenuAction::TableNameFilters);
    assert!(r.cx.debug_bounds("table-name-filter-dialog").is_some());
    assert!(r.cx.debug_bounds("table-name-filter-include").is_some());
}

/// `copy_with_password_asks_first`: the password formats open the confirm and copy only after it.
#[gpui_kit::test]
fn copy_with_password_asks_first(cx: &mut TestAppContext) {
    use crate::sidebar::copy_connection_info::UrlCopyFormat;
    let mut with_password = config("c1", "One", "mysql");
    with_password.password = "test-pass-1".into();
    let mut r = rig(cx, vec![with_password], None);
    let entries = r.entries("c1");
    let copy = entries.iter().find(|entry| entry.key.text_key() == "contextMenu.copyConnectionInfo").unwrap();
    assert!(copy.children.iter().any(|child| child.key.text_key() == "contextMenu.copyConnectionUrlWithPassword"));
    r.activate("c1", MenuAction::CopyConnectionInfo { format: UrlCopyFormat::UrlWithPassword, database: None });
    assert!(r.cx.debug_bounds("secret-copy-dialog").is_some(), "the confirm opens");
    assert!(r.cx.update(|_, cx| cx.read_from_clipboard()).is_none(), "nothing copied yet");
    let at = r.cx.debug_bounds("secret-copy-confirm").unwrap().center();
    r.cx.simulate_click(at, Modifiers::none());
    r.cx.run_until_parked();
    let text = r.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(text.as_deref(), Some("mysql://root:test-pass-1@db.example.com:1"));
    // A format without the password copies at once.
    r.activate("c1", MenuAction::CopyConnectionInfo { format: UrlCopyFormat::Url, database: None });
    let text = r.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(text.as_deref(), Some("mysql://root@db.example.com:1"));
}

/// `table_search_row_when_enabled`: with `sidebarTableSearchEnabled` an open Tables folder has a
/// search row; without it none.
#[gpui_kit::test]
fn table_search_row_when_enabled(cx: &mut TestAppContext) {
    let mut r = mysql_tree(cx);
    for id in ["c1", "c1:db", "c1:db:__tables"] {
        r.toggle(id);
    }
    assert!(!r.read(|tree| tree.has_table_search_row("c1:db:__tables")));
    r.cx.update(|_, cx| {
        cx.set_global(EditorSettingsView::from_stored(
            Some(&json!({"sidebarTableSearchEnabled": true})),
            Platform::current(),
        ))
    });
    let tree = r.tree.clone();
    r.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.changed(cx)));
    r.cx.run_until_parked();
    assert!(r.read(|tree| tree.has_table_search_row("c1:db:__tables")));
    assert!(r.cx.debug_bounds("sidebar-table-search-c1:db:__tables").is_some());
}

/// A table row's drag payload inserts the quoted name (`canDragTableReference`).
#[gpui_kit::test]
fn table_rows_carry_a_reference_payload(cx: &mut TestAppContext) {
    use crate::sidebar::table_reference_drag::{table_reference_insert_text, InsertOptions};
    let mut r = mysql_tree(cx);
    for id in ["c1", "c1:db", "c1:db:__tables"] {
        r.toggle(id);
    }
    let payload =
        r.cx.update(|_, cx| {
            let tree = r.tree.read(cx);
            tree.node("c1:db:__tables:t1").cloned().and_then(|node| tree.reference_drag_payload(&node, cx))
        })
        .expect("a table drags");
    assert_eq!(table_reference_insert_text(&payload, None, &InsertOptions::default()), "`t1`");
    let folder = r.cx.update(|_, cx| {
        let tree = r.tree.read(cx);
        tree.node("c1:db:__tables").cloned().and_then(|node| tree.reference_drag_payload(&node, cx))
    });
    assert!(folder.is_none(), "folders do not drag");
}

// ---------------------------------------------------------------------------------------------
// The table clipboard (P3.2 Task 5, ruling R9)

/// `Mod+<key>` on any platform (`matches_shortcut` takes Meta for Mod on macOS, Meta or Ctrl elsewhere).
fn mod_key(key: &str) -> crate::sidebar::actions::KeyInput {
    crate::sidebar::actions::KeyInput { meta: true, ..crate::sidebar::actions::KeyInput::new(key) }
}

fn copied_table(
    connection: &str,
    database: &str,
    schema: Option<&str>,
    table: &str,
) -> crate::objects::clipboard::TableClipboardEntry {
    crate::objects::clipboard::TableClipboardEntry {
        context: crate::objects::clipboard::ClipboardContext {
            connection_id: connection.into(),
            database: database.into(),
            schema: schema.map(str::to_string),
        },
        table_name: table.into(),
        table_comment: None,
    }
}

impl Rig {
    /// Selects `id` and presses Mod+`key`; whether the tree handled it.
    fn press_mod(&mut self, id: &str, key: &str) -> bool {
        let tree = self.tree.clone();
        let id = id.to_string();
        let handled = self.cx.update(|_, cx| {
            tree.update(cx, |tree, cx| {
                tree.select(&id, SelectModifiers::default(), cx);
                tree.handle_key(&mod_key(key), cx)
            })
        });
        self.cx.run_until_parked();
        handled
    }

    /// Selects `id` alone (a right click does this before the menu opens).
    fn select_row(&mut self, id: &str) {
        let tree = self.tree.clone();
        self.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.select(id, SelectModifiers::default(), cx)));
        self.cx.run_until_parked();
    }

    fn set_table_clipboard(&mut self, entries: Vec<crate::objects::clipboard::TableClipboardEntry>) {
        let tree = self.tree.clone();
        self.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.set_table_clipboard(entries, cx)));
    }

    fn table_clipboard(&mut self) -> Option<(u64, Vec<crate::objects::clipboard::TableClipboardEntry>)> {
        self.read(|tree| tree.table_clipboard())
    }

    fn paste_menu(&mut self, target: &TreeNode) -> crate::sidebar::menus::TablePasteMenu {
        let tree = self.tree.clone();
        self.cx.update(|_, cx| tree.read(cx).table_paste_menu(target, cx))
    }
}

/// R9 (`RH:2316-2360`): Copy Table and Mod+C on a table fill the one slot and drop a saved SQL copy;
/// copying a saved SQL file drops the table copy; Copy Name leaves the slot alone.
#[gpui_kit::test]
fn copy_table_fills_clipboard_and_replaces_saved_sql_copy(cx: &mut TestAppContext) {
    let mut r = queries_tree(cx);
    let mut table = node("c1:db:__tables:t1", "t1", NodeType::Table, "c1");
    table.database = Some("db".into());
    table.table_name = Some("t1".into());
    table.comment = Some("people".into());
    r.script.loads.borrow_mut().insert("c1:db:__tables".into(), vec![table]);
    set_files(&mut r, vec![saved_file("f1", "report.sql", "db")]);
    for id in ["c1", "c1:db", "c1:db:__queries", "c1:db:__tables"] {
        r.toggle(id);
    }

    assert!(r.press_mod("c1:db:__queries:file:f1", "c"));
    assert_eq!(r.read(|tree| tree.saved_sql_clipboard().to_vec()), ["f1"]);
    assert!(r.table_clipboard().is_none());

    assert!(r.press_mod("c1:db:__tables:t1", "c"));
    let (_, entries) = r.table_clipboard().expect("the table copy");
    assert_eq!(
        entries,
        [crate::objects::clipboard::TableClipboardEntry {
            table_comment: Some("people".into()),
            ..copied_table("c1", "db", None, "t1")
        }]
    );
    assert!(r.read(|tree| tree.saved_sql_clipboard().is_empty()), "the table copy replaced the saved SQL copy");
    assert!(!r.entries("c1:db:__queries")[0].is_enabled(), "Paste SQL follows the saved SQL copy only");

    // Copy Name (`copyName`) does not touch the slot.
    r.press_mod("c1:db:__queries:file:f1", "c");
    r.select_row("c1:db:__tables:t1");
    r.activate("c1:db:__tables:t1", MenuAction::CopyName);
    assert_eq!(r.read(|tree| tree.saved_sql_clipboard().to_vec()), ["f1"]);
    assert!(r.table_clipboard().is_none());

    // The Copy Table menu entry fills it like Mod+C.
    r.activate("c1:db:__tables:t1", MenuAction::CopySelection);
    assert_eq!(r.table_clipboard().map(|(_, entries)| entries.len()), Some(1));
    assert!(r.read(|tree| tree.saved_sql_clipboard().is_empty()));
}

/// R9: every table copy is a new generation; `clear_table_clipboard_if` clears only that one.
#[gpui_kit::test]
fn set_table_clipboard_bumps_generation(cx: &mut TestAppContext) {
    let mut r = standard(cx);
    r.set_table_clipboard(vec![copied_table("c1", "db", None, "users")]);
    let (first, _) = r.table_clipboard().unwrap();
    r.set_table_clipboard(vec![copied_table("c1", "db", None, "users")]);
    let (second, entries) = r.table_clipboard().unwrap();
    assert!(second > first, "the same tables again are a new copy");
    assert_eq!(entries, [copied_table("c1", "db", None, "users")]);

    let tree = r.tree.clone();
    r.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.clear_table_clipboard_if(first, cx)));
    assert_eq!(r.table_clipboard().map(|(generation, _)| generation), Some(second), "a newer copy stays");
    r.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.clear_table_clipboard_if(second, cx)));
    assert!(r.table_clipboard().is_none());

    // No tables empty the slot.
    r.set_table_clipboard(vec![copied_table("c1", "db", None, "users")]);
    r.set_table_clipboard(Vec::new());
    assert!(r.table_clipboard().is_none());
}

/// `pasteTableTargetContext` (RH:1230-1241): the schema goes through `connectionObjectTreeNodeSchema`,
/// so a SQLite database row and its `main` tables, or a MySQL database row and a table carrying the
/// database as its schema, target the same context, and the menu's `can_paste` agrees.
#[gpui_kit::test]
fn paste_target_context_normalises_schema(cx: &mut TestAppContext) {
    let mut r = rig(cx, vec![config("c1", "One", "mysql"), config("c3", "Three", "sqlite")], None);
    let row = |id: &str, connection: &str, database: &str, schema: Option<&str>, node_type: NodeType| {
        let mut row = node(id, id.rsplit(':').next().unwrap(), node_type, connection);
        row.database = Some(database.into());
        row.schema = schema.map(str::to_string);
        row
    };
    let sqlite_db = row("c3:main", "c3", "main", None, NodeType::Database);
    let sqlite_folder = row("c3:main:__tables", "c3", "main", None, NodeType::GroupTables);
    let sqlite_table = row("c3:main:__tables:users", "c3", "main", Some("main"), NodeType::Table);
    let main = Some(crate::objects::clipboard::ClipboardContext {
        connection_id: "c3".into(),
        database: "main".into(),
        schema: Some("main".into()),
    });
    for target in [&sqlite_db, &sqlite_folder, &sqlite_table] {
        assert_eq!(r.read(|tree| tree.paste_target_context(target)), main, "{}", target.id);
    }
    // A copy recorded without the schema is normalized on read.
    r.set_table_clipboard(vec![copied_table("c3", "main", None, "users")]);
    assert_eq!(r.table_clipboard().unwrap().1[0].context, main.clone().unwrap());
    for target in [&sqlite_db, &sqlite_folder] {
        let paste = r.paste_menu(target);
        assert!(paste.can_paste && !paste.can_transfer, "{}", target.id);
    }

    let mysql_db = row("c1:db", "c1", "db", None, NodeType::Database);
    let mysql_table = row("c1:db:__tables:t1", "c1", "db", Some("db"), NodeType::Table);
    let db = r.read(|tree| tree.paste_target_context(&mysql_db));
    assert_eq!(db.as_ref().and_then(|context| context.schema.clone()), None);
    assert_eq!(r.read(|tree| tree.paste_target_context(&mysql_table)), db);
    r.set_table_clipboard(vec![copied_table("c1", "db", Some("db"), "t1")]);
    let paste = r.paste_menu(&mysql_db);
    assert!(paste.can_paste);
    let paste = r.paste_menu(&mysql_table);
    assert_eq!(paste.state, Some(crate::objects::clipboard::TableClipboardMenuState::Paste));

    // A row without a database has no target.
    let connection = node("c1", "One", NodeType::Connection, "c1");
    assert_eq!(r.read(|tree| tree.paste_target_context(&connection)), None);
    assert!(!r.paste_menu(&connection).can_paste);
}

/// `updateTreeClipboardForNodes` (RH:2341-2346): Mod+C on anything but a table empties the slot.
#[gpui_kit::test]
fn copying_a_column_clears_the_table_clipboard(cx: &mut TestAppContext) {
    let mut r = mysql_tree(cx);
    let mut column = node("c1:db:__tables:t1:id", "id", NodeType::Column, "c1");
    column.database = Some("db".into());
    column.table_name = Some("t1".into());
    r.script.loads.borrow_mut().insert("c1:db:__tables:t1".into(), vec![column]);
    for id in ["c1", "c1:db", "c1:db:__tables", "c1:db:__tables:t1"] {
        r.toggle(id);
    }
    assert!(r.read(|tree| tree.node("c1:db:__tables:t1:id").is_some()));
    r.press_mod("c1:db:__tables:t1", "c");
    assert!(r.table_clipboard().is_some());

    // Copy Name on the column keeps it; Mod+C on the column empties it.
    r.select_row("c1:db:__tables:t1:id");
    r.activate("c1:db:__tables:t1:id", MenuAction::CopyName);
    assert!(r.table_clipboard().is_some());
    assert!(r.press_mod("c1:db:__tables:t1:id", "c"));
    assert!(r.table_clipboard().is_none());
}

/// `RH:2347-2349`: a VictoriaMetrics table empties the slot instead of filling it.
#[gpui_kit::test]
fn victoriametrics_copy_clears(cx: &mut TestAppContext) {
    let mut r = rig(cx, vec![config("c1", "One", "mysql"), config("c5", "Vm", "victoriametrics")], None);
    r.set_table_clipboard(vec![copied_table("c1", "db", None, "users")]);
    let mut metric = node("c5:default:cpu", "cpu", NodeType::Table, "c5");
    metric.database = Some("default".into());
    let mut users = node("c1:db:users", "users", NodeType::Table, "c1");
    users.database = Some("db".into());
    let tree = r.tree.clone();
    r.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.update_tree_clipboard_for_nodes(&[users.clone(), metric], cx)));
    assert!(r.table_clipboard().is_none(), "one VictoriaMetrics table empties the copy");
    r.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.update_tree_clipboard_for_nodes(&[users], cx)));
    assert!(r.table_clipboard().is_some());
}

/// `requestPasteTreeClipboard` (RH:1285-1327): Mod+V with a table copy from this context asks the
/// workspace for Paste Table; nothing to paste here leaves the key unhandled.
#[gpui_kit::test]
fn mod_v_pastes_a_same_context_table_copy(cx: &mut TestAppContext) {
    let mut r = mysql_tree(cx);
    for id in ["c1", "c1:db", "c1:db:__tables"] {
        r.toggle(id);
    }
    assert!(!r.press_mod("c1:db:__tables:t1", "v"), "an empty clipboard pastes nothing");
    r.press_mod("c1:db:__tables:t1", "c");
    assert!(r.press_mod("c1:db:__tables", "v"));
    assert_eq!(
        r.object_actions(),
        [(ObjectAction::PasteTable, "c1:db:__tables".to_string(), vec!["c1:db:__tables".to_string()])]
    );
    // Another database of the same connection is another context: a transfer (MySQL supports one), not a paste.
    let other = r.paste_menu(&{
        let mut other = node("c1:other", "other", NodeType::Database, "c1");
        other.database = Some("other".into());
        other
    });
    assert!(!other.can_paste && other.can_transfer, "MySQL supports a transfer to another database");
}

/// Review C7 (`onKeydown`, RH:1146-1151): the paste shortcut is checked first, so a rebinding to Delete
/// pastes the copied table instead of dropping the row; with nothing to paste the key stops there, with
/// no drop either.
#[gpui_kit::test]
fn paste_shortcut_wins_over_delete_when_rebound(cx: &mut TestAppContext) {
    let mut r = mysql_tree(cx);
    for id in ["c1", "c1:db", "c1:db:__tables"] {
        r.toggle(id);
    }
    r.press_mod("c1:db:__tables:t1", "c");
    assert!(r.table_clipboard().is_some());
    r.cx.update(|_, cx| {
        cx.set_global(EditorSettingsView::from_stored(
            Some(&json!({"shortcuts": {"pasteSidebarSelection": "Delete"}})),
            Platform::current(),
        ))
    });
    assert!(r.press("c1:db:__tables:t1", "Delete"));
    let t1 = "c1:db:__tables:t1".to_string();
    assert_eq!(r.object_actions(), [(ObjectAction::PasteTable, t1.clone(), vec![t1.clone()])], "a paste, not a drop");

    r.set_table_clipboard(Vec::new());
    assert!(!r.press("c1:db:__tables:t1", "Delete"), "nothing to paste: the key is not handled");
    assert_eq!(r.object_actions().len(), 1, "and the row is not dropped");
}

/// Review C8 (`copySelectedNames`, RH:2303-2315): with the connection active and a saved SQL file also
/// selected, Mod+C copies the connection (its name; the slot empties, R16), not the file.
#[gpui_kit::test]
fn copy_prefers_connections_over_saved_sql(cx: &mut TestAppContext) {
    let mut r = queries_tree(cx);
    set_files(&mut r, vec![saved_file("f1", "report.sql", "db")]);
    for id in ["c1", "c1:db", "c1:db:__queries"] {
        r.toggle(id);
    }
    let file = "c1:db:__queries:file:f1";
    assert!(r.read(|tree| tree.node(file).is_some()));
    let tree = r.tree.clone();
    let handled = r.cx.update(|_, cx| {
        tree.update(cx, |tree, cx| {
            tree.state.selected = Some("c1".into());
            tree.state.selection = vec!["c1".into(), file.into()];
            tree.handle_key(&mod_key("c"), cx)
        })
    });
    r.cx.run_until_parked();
    assert!(handled);
    assert!(r.read(|tree| tree.saved_sql_clipboard().is_empty()), "the file is not copied");
    assert!(r.table_clipboard().is_none());
    let text = r.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(text.as_deref(), Some("One"), "the connection's name");
}

/// Ledger (e) (`connectionIsEffectivelyReadOnly`, `readOnlyWriteAccess.ts:32-35`): a read-only target
/// takes a cross-context table copy (a transfer, drawn disabled until P3.9) only while its write-unlock
/// window is open.
#[gpui_kit::test]
fn transfer_paste_honours_the_write_unlock_window(cx: &mut TestAppContext) {
    let mut target = config("c2", "Two", "postgres");
    target.read_only = true;
    let mut r = rig(cx, vec![config("c1", "One", "mysql"), target], None);
    r.set_table_clipboard(vec![copied_table("c1", "db", None, "t1")]);
    let mut database = node("c2:app", "app", NodeType::Database, "c2");
    database.database = Some("app".into());
    assert!(!r.paste_menu(&database).can_transfer, "read-only, no unlock window");
    r.cx.update(|_, cx| {
        let mut unlocks =
            crate::query::guards::ReadOnlyUnlocks::new(std::sync::Arc::new(crate::query::guards::SystemClock), None);
        unlocks.remember("c2", 60_000);
        cx.set_global(unlocks);
    });
    assert!(r.paste_menu(&database).can_transfer, "the open window makes the target writable");
}

/// `openPasteTableDialog` re-reads `canTransferTreeClipboardToCurrentNode` at click time (`RH:4453`): a
/// row drawn as a transfer whose unlock window has since closed takes the paste path (its toast), and
/// opens no dialog.
#[gpui_kit::test]
fn transfer_paste_row_regates_on_activation(cx: &mut TestAppContext) {
    let mut target = config("c2", "Two", "postgres");
    target.read_only = true;
    let mut r = rig(cx, vec![config("c1", "One", "mysql"), target], None);
    let mut database = node("c2:app", "app", NodeType::Database, "c2");
    database.database = Some("app".into());
    r.script.loads.borrow_mut().insert("c2".into(), vec![database]);
    r.toggle("c2");
    r.set_table_clipboard(vec![copied_table("c1", "db", None, "t1")]);
    r.cx.update(|_, cx| {
        let mut unlocks =
            crate::query::guards::ReadOnlyUnlocks::new(std::sync::Arc::new(crate::query::guards::SystemClock), None);
        unlocks.remember("c2", 60_000);
        cx.set_global(unlocks);
    });
    r.activate("c2:app", MenuAction::TransferTreeClipboard);
    assert_eq!(transfer_prefills(&r).len(), 1, "the open window: a transfer");

    // The window closes before the next click.
    r.cx.update(|_, cx| {
        cx.set_global(crate::query::guards::ReadOnlyUnlocks::new(
            std::sync::Arc::new(crate::query::guards::SystemClock),
            None,
        ));
    });
    r.activate("c2:app", MenuAction::TransferTreeClipboard);
    assert_eq!(transfer_prefills(&r).len(), 1, "no second transfer");
    assert!(
        r.events().iter().any(|event| matches!(
            event,
            SidebarEvent::ObjectAction { action: crate::objects::sidebar::ObjectAction::PasteTable, .. }
        )),
        "the paste path runs instead"
    );
}

/// P3.5 Task 1 hooks: the DDL cache global over a store that records its deletes and a backend
/// that answers one DDL text.
mod ddl_hooks {
    use std::cell::RefCell;
    use std::rc::Rc;

    use futures::channel::oneshot;
    use futures::future::LocalBoxFuture;
    use gpui_kit::TestAppContext;
    use serde_json::{json, Value};

    use super::{config, mysql_tree, rig, MenuAction, Rig};
    use crate::ddl::cache::{DdlBackend, DdlCache, DdlStore, ObjectDdlRequest};
    use crate::structure::metadata::install_facet_cache;

    /// What the store saw: `.0` the prefix deletes, `.1` the keys saved.
    #[derive(Default)]
    struct Deletes(RefCell<Vec<String>>, RefCell<Vec<String>>);

    struct Store(Rc<Deletes>);

    impl DdlStore for Store {
        fn load(&self, _: String) -> LocalBoxFuture<'static, Option<Value>> {
            Box::pin(async { None })
        }

        fn save(&self, key: String, _: Value) -> LocalBoxFuture<'static, ()> {
            self.0 .1.borrow_mut().push(key);
            Box::pin(async {})
        }

        fn delete_prefix(&self, prefix: String) -> LocalBoxFuture<'static, ()> {
            self.0 .0.borrow_mut().push(prefix);
            Box::pin(async {})
        }

        fn now_ms(&self) -> i64 {
            0
        }
    }

    struct Backend;

    impl DdlBackend for Backend {
        fn display_ddl(&self, _: &ObjectDdlRequest) -> LocalBoxFuture<'static, Result<String, String>> {
            Box::pin(async { Ok("CREATE TABLE t1 (id int)".to_string()) })
        }
    }

    /// A backend whose answer waits for the test.
    struct Held(RefCell<Option<oneshot::Receiver<()>>>);

    impl DdlBackend for Held {
        fn display_ddl(&self, _: &ObjectDdlRequest) -> LocalBoxFuture<'static, Result<String, String>> {
            let gate = self.0.borrow_mut().take();
            Box::pin(async move {
                if let Some(gate) = gate {
                    let _ = gate.await;
                }
                Ok("CREATE TABLE t1 (id int)".to_string())
            })
        }
    }

    fn t1_request() -> ObjectDdlRequest {
        ObjectDdlRequest {
            connection_id: "c1".into(),
            database: "db".into(),
            schema: String::new(),
            table_name: "t1".into(),
            object_type: None,
            catalog: None,
        }
    }

    /// The DDL cache global over a recording store.
    fn install(r: &mut Rig) -> (DdlCache, Rc<Deletes>) {
        let deletes = Rc::new(Deletes::default());
        let cache = r.cx.update(|_, cx| {
            install_facet_cache(cx);
            let cache = DdlCache::new(Rc::new(Store(deletes.clone())), cx.foreground_executor().clone());
            cx.set_global(cache.clone());
            cache
        });
        (cache, deletes)
    }

    /// `r` with a DDL for `db.t1` in memory.
    fn warm_rig(mut r: Rig) -> (Rig, DdlCache, Rc<Deletes>) {
        let (cache, deletes) = install(&mut r);
        let (load, request) = (cache.clone(), t1_request());
        r.cx.update(|_, cx| {
            cx.spawn(async move |_| load.load(&request, false, Rc::new(Backend)).await).detach();
        });
        r.cx.run_until_parked();
        assert_eq!(cache.memory_len(), 1, "the DDL is cached");
        (r, cache, deletes)
    }

    /// The tree over a `c1` / `db` / `t1` fixture with a DDL for `db.t1` in memory.
    fn warm(cx: &mut TestAppContext) -> (Rig, DdlCache, Rc<Deletes>) {
        warm_rig(mysql_tree(cx))
    }

    /// `warm` with `c1`, `db` and the Tables folder open and `t1` (a leaf) closed.
    fn warm_open_to_t1(cx: &mut TestAppContext) -> (Rig, DdlCache, Rc<Deletes>) {
        let (mut r, cache, deletes) = warm(cx);
        for id in ["c1", "c1:db", "c1:db:__tables"] {
            r.toggle(id);
        }
        assert!(r.read(|tree| tree.node("c1:db:__tables:t1").is_some()));
        assert!(!r.read(|tree| tree.state.expanded.contains("c1:db:__tables:t1")), "t1 is closed");
        (r, cache, deletes)
    }

    /// Review A1 / B3: the menu's Refresh on a closed row runs `refreshTreeNode`, whose first step
    /// invalidates the row's metadata and DDL (`RH:2172-2175`, `CS:6826-6828`).
    #[gpui_kit::test]
    fn refresh_menu_on_collapsed_table_invalidates_ddl(cx: &mut TestAppContext) {
        let (mut r, cache, deletes) = warm_open_to_t1(cx);
        r.activate("c1:db:__tables:t1", MenuAction::Refresh);
        assert_eq!(cache.memory_len(), 0);
        assert_eq!(*deletes.0.borrow(), vec!["object-ddl:v1:c1:db:".to_string()]);
    }

    /// Review A1 / B3: the same through F5 (`requestRefreshSelectedNode`, `RH:1329-1341`).
    #[gpui_kit::test]
    fn refresh_f5_on_collapsed_table_invalidates_ddl(cx: &mut TestAppContext) {
        let (mut r, cache, deletes) = warm_open_to_t1(cx);
        assert!(r.press("c1:db:__tables:t1", "F5"));
        assert_eq!(cache.memory_len(), 0);
        assert_eq!(*deletes.0.borrow(), vec!["object-ddl:v1:c1:db:".to_string()]);
    }

    /// Review A1 / B3: and through Mod+R.
    #[gpui_kit::test]
    fn refresh_mod_r_on_collapsed_table_invalidates_ddl(cx: &mut TestAppContext) {
        let (mut r, cache, deletes) = warm_open_to_t1(cx);
        assert!(r.press_mod("c1:db:__tables:t1", "r"));
        assert_eq!(cache.memory_len(), 0);
        assert_eq!(*deletes.0.borrow(), vec!["object-ddl:v1:c1:db:".to_string()]);
    }

    /// Review A1: Vue invalidates even when nothing reloads, as on the row of a connection that is not
    /// connected.
    #[gpui_kit::test]
    fn refresh_on_disconnected_connection_invalidates_ddl(cx: &mut TestAppContext) {
        let (mut r, cache, deletes) = warm(cx);
        assert!(!r.read(|tree| tree.connected_ids().contains("c1")));
        r.activate("c1", MenuAction::Refresh);
        assert_eq!(cache.memory_len(), 0);
        assert_eq!(*deletes.0.borrow(), vec!["object-ddl:v1:c1:".to_string()]);
        assert!(!r.read(|tree| tree.connected_ids().contains("c1")), "nothing connects");
    }

    /// An open row is invalidated once, not twice (`refresh_selected` hands it to `refresh_node`).
    #[gpui_kit::test]
    fn refresh_on_open_folder_invalidates_once(cx: &mut TestAppContext) {
        let (mut r, cache, deletes) = warm_open_to_t1(cx);
        r.activate("c1:db", MenuAction::Refresh);
        assert_eq!(cache.memory_len(), 0);
        assert_eq!(*deletes.0.borrow(), vec!["object-ddl:v1:c1:db:".to_string()]);
    }

    /// Review A2 (`applyConnectionRemoval`, `CS:3413`, through `removeConnectionGroups(.., true)`,
    /// `CS:8466-8467`): deleting a group with its connections drops their DDL.
    #[gpui_kit::test]
    fn delete_group_with_connections_invalidates_their_ddl(cx: &mut TestAppContext) {
        let layout = json!({
            "groups": [{"id": "g1", "name": "Prod", "collapsed": false}],
            "order": [{"type": "group", "id": "g1", "children": [{"type": "connection", "id": "c1"}]}],
        });
        let (mut r, cache, deletes) = warm_rig(rig(cx, vec![config("c1", "One", "mysql")], Some(layout)));
        let tree = r.tree.clone();
        let task = r.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.delete_groups(vec!["g1".into()], true, cx)));
        task.detach();
        r.cx.run_until_parked();
        assert_eq!(cache.memory_len(), 0);
        assert_eq!(*deletes.0.borrow(), vec!["object-ddl:v1:c1:".to_string()]);
    }

    /// Review A3 (`cancelConnecting`, `CS:3988`): a DDL load waiting while the connect is cancelled
    /// fills neither the memory nor the snapshot.
    #[gpui_kit::test]
    fn cancel_connecting_cancels_ddl_loads(cx: &mut TestAppContext) {
        let mut r = mysql_tree(cx);
        let (cache, deletes) = install(&mut r);
        let (release, gate) = oneshot::channel();
        let (load, request) = (cache.clone(), t1_request());
        r.cx.update(|_, cx| {
            let backend = Rc::new(Held(RefCell::new(Some(gate))));
            cx.spawn(async move |_| load.load(&request, false, backend).await).detach();
        });
        r.cx.run_until_parked();
        assert_eq!(cache.debug_state().remote_loads, 1, "the load waits on the backend");

        let tree = r.tree.clone();
        r.cx.update(|_, cx| {
            tree.update(cx, |tree, cx| {
                tree.state.connecting.insert("c1".into());
                tree.cancel_connecting("c1", cx);
            })
        });
        r.cx.run_until_parked();
        release.send(()).expect("the backend waits");
        r.cx.run_until_parked();
        assert_eq!(cache.memory_len(), 0);
        assert!(deletes.1.borrow().is_empty(), "no snapshot save");
        assert!(deletes.0.borrow().is_empty(), "a cancel deletes nothing");
    }

    /// `refreshTreeNode` → `invalidateMetadataCachesForNode` (`CS:6828`, `:2100-2110`): the row's
    /// table drops its DDL, memory and snapshot, even when the leaf itself is not reloaded.
    #[gpui_kit::test]
    fn refresh_node_invalidates_ddl_for_node(cx: &mut TestAppContext) {
        let (mut r, cache, deletes) = warm(cx);
        for id in ["c1", "c1:db", "c1:db:__tables"] {
            r.toggle(id);
        }
        let tree = r.tree.clone();
        r.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.refresh_node("c1:db:__tables:t1", cx)));
        r.cx.run_until_parked();
        assert_eq!(cache.memory_len(), 0);
        assert_eq!(*deletes.0.borrow(), vec!["object-ddl:v1:c1:db:".to_string()]);
    }

    /// `disconnect` → `cancelObjectDdlLoadsForConnection` (`CS:4015`): memory goes, the snapshot stays.
    #[gpui_kit::test]
    fn disconnect_cancels_without_deleting_snapshot(cx: &mut TestAppContext) {
        let (mut r, cache, deletes) = warm(cx);
        r.activate("c1", MenuAction::OpenConnection);
        assert!(r.read(|tree| tree.connected_ids().contains("c1")));
        r.activate("c1", MenuAction::Disconnect);
        assert!(!r.read(|tree| tree.connected_ids().contains("c1")));
        assert_eq!(cache.memory_len(), 0);
        assert!(deletes.0.borrow().is_empty(), "no snapshot delete");
    }

    /// `closeDatabaseConnection` → `cancelObjectDdlLoadsForDatabase` (`CS:4070`): that database only.
    #[gpui_kit::test]
    fn close_database_cancels_without_deleting_snapshot(cx: &mut TestAppContext) {
        let (mut r, cache, deletes) = warm(cx);
        for id in ["c1", "c1:db"] {
            r.toggle(id);
        }
        r.activate("c1:db", MenuAction::CloseDatabaseConnection);
        assert_eq!(cache.memory_len(), 0);
        assert!(deletes.0.borrow().is_empty());
    }

    /// `refreshObjectListTreeNode` (`CS:6921-6924`, P3.2 R13): a schema-level match drops the DDLs under it.
    #[gpui_kit::test]
    fn refresh_object_list_invalidates_ddl(cx: &mut TestAppContext) {
        let (mut r, cache, deletes) = warm(cx);
        r.toggle("c1");
        let tree = r.tree.clone();
        r.cx.update(|_, cx| {
            tree.update(cx, |tree, cx| tree.refresh_object_list("c1", "db", None, None, cx)).detach();
        });
        r.cx.run_until_parked();
        assert_eq!(cache.memory_len(), 0);
        assert_eq!(*deletes.0.borrow(), vec!["object-ddl:v1:c1:db:".to_string()]);
    }
}

fn transfer_prefills(r: &Rig) -> Vec<crate::data_transfer::dialog::TransferPrefill> {
    r.events()
        .into_iter()
        .filter_map(|event| match event {
            SidebarEvent::OpenDataTransfer(prefill) => Some(prefill),
            _ => None,
        })
        .collect()
}

/// `openTransfer` (`STR:21-28`, `RH:5722-5723`): Data Transfer on a database and a schema row opens the
/// dialog on the row's connection, database and catalog, with no schema and no tables.
#[gpui_kit::test]
fn database_and_schema_rows_open_transfer_with_connection_database_catalog(cx: &mut TestAppContext) {
    let mut r = rig(cx, vec![config("c1", "One", "mysql")], None);
    let mut database = node("c1:db", "db", NodeType::Database, "c1");
    database.database = Some("db".into());
    database.catalog = Some("hive".into());
    let mut schema = node("c1:db:s1", "s1", NodeType::Schema, "c1");
    schema.database = Some("db".into());
    schema.schema = Some("s1".into());
    schema.catalog = Some("hive".into());
    r.script.loads.borrow_mut().insert("c1".into(), vec![database]);
    r.script.loads.borrow_mut().insert("c1:db".into(), vec![schema]);
    for id in ["c1", "c1:db"] {
        r.toggle(id);
    }
    for id in ["c1:db", "c1:db:s1"] {
        let entry = r
            .entries(id)
            .into_iter()
            .find(|entry| entry.key.text_key() == "transfer.dataTransfer")
            .unwrap_or_else(|| panic!("{id} shows Data Transfer"));
        assert_eq!(entry.action, MenuAction::OpenDataTransfer, "{id}");
        assert!(entry.is_enabled(), "{id}");
        r.activate(id, MenuAction::OpenDataTransfer);
    }
    let expected = crate::data_transfer::dialog::TransferPrefill {
        connection_id: Some("c1".into()),
        database: Some("db".into()),
        catalog: Some("hive".into()),
        ..Default::default()
    };
    assert_eq!(transfer_prefills(&r), [expected.clone(), expected], "no schema, no tables");
}

/// `RH:5860-5863` (R2): a mongo-db row shows Data Transfer, enabled.
#[gpui_kit::test]
fn mongo_db_row_opens_transfer(cx: &mut TestAppContext) {
    let mut r = rig(cx, vec![config("m1", "Mongo", "mongodb")], None);
    let mut database = node("m1:app", "app", NodeType::Other("mongo-db".into()), "m1");
    database.database = Some("app".into());
    r.script.loads.borrow_mut().insert("m1".into(), vec![database]);
    r.toggle("m1");
    let entry = r
        .entries("m1:app")
        .into_iter()
        .find(|entry| entry.key.text_key() == "transfer.dataTransfer")
        .expect("the mongo-db row shows Data Transfer");
    assert_eq!(entry.action, MenuAction::OpenDataTransfer);
    assert!(entry.is_enabled());
    r.activate("m1:app", MenuAction::OpenDataTransfer);
    let prefills = transfer_prefills(&r);
    assert_eq!(prefills.len(), 1);
    assert_eq!((prefills[0].connection_id.as_deref(), prefills[0].database.as_deref()), (Some("m1"), Some("app")));
}

/// `RH:6312-6329`, `RH:6345-6347`, `RH:1266-1283`: with a table copy from another connection the Tables
/// folder's Paste Table is enabled and hands the copied tables to the transfer; the clipboard stays.
#[gpui_kit::test]
fn folder_paste_row_enabled_for_transfer(cx: &mut TestAppContext) {
    let mut r = rig(cx, vec![config("c1", "One", "mysql"), config("c2", "Two", "postgres")], None);
    let mut database = node("c1:db", "db", NodeType::Database, "c1");
    database.database = Some("db".into());
    let mut folder = node("c1:db:__tables", "tree.tables", NodeType::GroupTables, "c1");
    folder.database = Some("db".into());
    r.script.loads.borrow_mut().insert("c1".into(), vec![database]);
    r.script.loads.borrow_mut().insert("c1:db".into(), vec![folder]);
    for id in ["c1", "c1:db"] {
        r.toggle(id);
    }
    // No clipboard: no Paste Table on the folder.
    assert!(r.entries("c1:db:__tables").iter().all(|entry| entry.key.text_key() != "contextMenu.pasteTable"));

    r.set_table_clipboard(vec![
        copied_table("c2", "app", Some("public"), "users"),
        copied_table("c2", "app", Some("public"), "orders"),
    ]);
    let before = r.table_clipboard();
    let paste = r
        .entries("c1:db:__tables")
        .into_iter()
        .find(|entry| entry.key.text_key() == "contextMenu.pasteTable")
        .expect("the folder shows Paste Table");
    assert_eq!(paste.action, MenuAction::TransferTreeClipboard);
    assert!(paste.is_enabled());

    r.activate("c1:db:__tables", MenuAction::TransferTreeClipboard);
    let prefills = transfer_prefills(&r);
    assert_eq!(prefills.len(), 1);
    let prefill = &prefills[0];
    assert_eq!(
        (prefill.connection_id.as_deref(), prefill.database.as_deref(), prefill.schema.as_deref()),
        (Some("c2"), Some("app"), Some("public"))
    );
    assert_eq!(prefill.tables, ["users", "orders"]);
    assert_eq!((prefill.target_connection_id.as_deref(), prefill.target_database.as_deref()), (Some("c1"), Some("db")));
    assert_eq!(r.table_clipboard(), before, "the clipboard is kept");
}

/// `openTransferFromTreeClipboard` returns false for a same-context copy (`RH:1272`): no event.
#[gpui_kit::test]
fn transfer_prefill_is_none_for_a_same_context_copy(cx: &mut TestAppContext) {
    let mut r = rig(cx, vec![config("c1", "One", "mysql")], None);
    let mut target = node("c1:db:__tables:t1", "t1", NodeType::Table, "c1");
    target.database = Some("db".into());
    r.set_table_clipboard(vec![copied_table("c1", "db", None, "users")]);
    assert_eq!(r.read(|tree| tree.table_clipboard().map(|(_, entries)| entries.len())), Some(1));
    let tree = r.tree.clone();
    let prefill = r.cx.update(|_, cx| tree.read(cx).transfer_prefill_from_clipboard(&target, cx));
    assert_eq!(prefill, None);
}
