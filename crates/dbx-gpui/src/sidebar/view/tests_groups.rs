//! Groups, pins, inline rename and drag reorder on the tree (P2.3 Task 8), over a scripted
//! backend that records every save. The data steps over the real repository and Keychain
//! (rename, delete with connections, pins) are in `tests/sidebar_groups.rs`.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use futures::future::BoxFuture;
use gpui_kit::{point, px, size, AppContext as _, Entity, TestAppContext, VisualTestContext};
use serde_json::{json, Value};

use super::drag::{DragKind, DRAG_THRESHOLD};
use super::{SidebarBackend, SidebarEvent, SidebarTree};
use crate::i18n::{I18n, Locale};
use crate::settings::editor::{EditorSettingsView, Platform};
use crate::sidebar::layout::DropPosition;
use crate::sidebar::node::{NodeType, TreeNode};
use crate::sidebar::pins::pin_key;
use crate::theme::DbxTheme;

#[derive(Default)]
struct Script {
    layout_saves: RefCell<Vec<Value>>,
    pin_saves: RefCell<Vec<Vec<String>>>,
    renames: RefCell<Vec<(String, String)>>,
    deleted: RefCell<Vec<Vec<String>>>,
    rename_result: RefCell<Option<Result<(), String>>>,
    /// The rows each node loads.
    loads: RefCell<std::collections::HashMap<String, Vec<TreeNode>>>,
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
        let rows = self.0.loads.borrow().get(&node.id).cloned();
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

    fn rename_connection(&self, connection_id: String, name: String) -> BoxFuture<'static, Result<(), String>> {
        self.0.renames.borrow_mut().push((connection_id, name));
        let result = self.0.rename_result.borrow().clone().unwrap_or(Ok(()));
        Box::pin(async move { result })
    }

    fn delete_connections(
        &self,
        connection_ids: Vec<String>,
        settings: Option<EditorSettingsView>,
    ) -> BoxFuture<'static, Result<Option<EditorSettingsView>, String>> {
        self.0.deleted.borrow_mut().push(connection_ids);
        Box::pin(async move { Ok(settings) })
    }
}

fn sqlite(id: &str, name: &str) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": id, "name": name, "db_type": "sqlite", "host": "/tmp/x.sqlite", "port": 0, "username": "", "password": "",
    }))
    .expect("config")
}

/// `g1` "Prod" (open) holding `c1`, `c2`; then `g2` "Dev" (open) holding `c3`; then `c4`.
fn standard_layout() -> Value {
    json!({
        "groups": [
            {"id": "g1", "name": "Prod", "collapsed": false},
            {"id": "g2", "name": "Dev", "collapsed": false},
        ],
        "order": [
            {"type": "group", "id": "g1", "children": [{"type": "connection", "id": "c1"}, {"type": "connection", "id": "c2"}]},
            {"type": "group", "id": "g2", "children": [{"type": "connection", "id": "c3"}]},
            {"type": "connection", "id": "c4"},
        ],
    })
}

fn configs() -> Vec<ConnectionConfig> {
    (1..=4).map(|n| sqlite(&format!("c{n}"), &format!("Conn {n}"))).collect()
}

struct Rig {
    tree: Entity<SidebarTree>,
    cx: VisualTestContext,
    script: Rc<Script>,
    events: Rc<RefCell<Vec<SidebarEvent>>>,
    _sub: gpui_kit::Subscription,
}

fn rig(
    cx: &mut TestAppContext,
    configs: Vec<ConnectionConfig>,
    layout: Option<Value>,
    pinned: Vec<String>,
    settings: Value,
) -> Rig {
    let script = Rc::new(Script::default());
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(I18n::new(Locale::En));
        cx.set_global(EditorSettingsView::from_stored(Some(&settings), Platform::current()));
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
    cx.simulate_resize(size(px(320.), px(600.)));
    let handle = tree.clone();
    cx.update(|_, cx| handle.update(cx, |tree, cx| tree.set_connections(configs, layout, pinned, cx)));
    cx.run_until_parked();
    Rig { tree, cx, script, events, _sub: sub }
}

fn standard(cx: &mut TestAppContext) -> Rig {
    rig(cx, configs(), Some(standard_layout()), Vec::new(), json!({}))
}

impl Rig {
    fn rows(&mut self) -> Vec<String> {
        let tree = self.tree.clone();
        self.cx.update(|_, cx| tree.read(cx).flat_rows().into_iter().map(|row| row.id).collect())
    }

    fn with<R>(&mut self, run: impl FnOnce(&mut SidebarTree, &mut gpui_kit::Context<SidebarTree>) -> R) -> R {
        let tree = self.tree.clone();
        let out = self.cx.update(|_, cx| tree.update(cx, run));
        self.cx.run_until_parked();
        out
    }

    fn with_window<R>(
        &mut self,
        run: impl FnOnce(&mut SidebarTree, &mut gpui_kit::Window, &mut gpui_kit::Context<SidebarTree>) -> R,
    ) -> R {
        let tree = self.tree.clone();
        let out = self.cx.update(|window, cx| tree.update(cx, |tree, cx| run(tree, window, cx)));
        self.cx.run_until_parked();
        out
    }

    /// The saved layout as `(group ids with names, order)`.
    fn layout(&mut self) -> Value {
        let tree = self.tree.clone();
        self.cx.update(|_, cx| tree.read(cx).layout().cloned().expect("layout"))
    }

    fn row_rect(&mut self, id: &str) -> gpui_kit::Bounds<gpui_kit::Pixels> {
        let selector: &'static str = Box::leak(format!("sidebar-row-{id}").into_boxed_str());
        self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("row {id} is not painted"))
    }

    /// A pointer position `fraction` of the way down row `id`, 20 px from the list's left edge.
    fn at(&mut self, id: &str, fraction: f32) -> gpui_kit::Point<gpui_kit::Pixels> {
        let rect = self.row_rect(id);
        point(rect.origin.x + px(20.), rect.origin.y + rect.size.height * fraction)
    }

    /// Presses on `from`, moves to `fraction` of `to` and returns the drop target.
    fn drag_over(&mut self, from: &str, to: &str, fraction: f32) -> Option<(String, DropPosition)> {
        let start = self.at(from, 0.5);
        let over = self.at(to, fraction);
        let from = from.to_string();
        self.with(|tree, cx| {
            tree.row_mouse_down(&from, start);
            tree.drag_moved(over, cx);
            tree.drop_target()
        })
    }

    fn release(&mut self) {
        self.with(|tree, cx| tree.drag_released(cx));
    }

    fn advance(&mut self, ms: u64) {
        self.cx.executor().advance_clock(Duration::from_millis(ms));
        self.cx.run_until_parked();
    }
}

fn group_names(layout: &Value) -> Vec<(String, String)> {
    layout["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|group| (group["id"].as_str().unwrap().to_string(), group["name"].as_str().unwrap().to_string()))
        .collect()
}

fn order_ids(entries: &Value) -> Vec<String> {
    entries.as_array().unwrap().iter().map(|entry| entry["id"].as_str().unwrap().to_string()).collect()
}

// ------------------------------------------------------------------------------- groups

#[gpui_kit::test]
fn new_group_creates_and_starts_inline_rename(cx: &mut TestAppContext) {
    let mut rig = rig(cx, vec![sqlite("c1", "One")], None, Vec::new(), json!({}));
    let id = rig.with_window(|tree, window, cx| tree.create_group(None, window, cx));

    // The group exists with the `connectionGroup.newGroupDefault` label, selected, in rename mode.
    let tree = rig.tree.clone();
    rig.cx.update(|window, cx| {
        let tree = tree.read(cx);
        assert_eq!(tree.node(&id).map(|node| node.label.as_str()), Some("New Group"));
        assert_eq!(tree.renaming_id(), Some(id.as_str()));
        assert_eq!(tree.rename_text(cx), "New Group");
        assert_eq!(tree.state().selected.as_deref(), Some(id.as_str()));
        assert!(tree.rename_input_focus(cx).is_focused(window), "the input is focused");
    });

    // Enter saves the typed name in the layout, 300 ms later.
    rig.with_window(|tree, window, cx| {
        tree.set_rename_text("Staging", window, cx);
        tree.finish_rename(true, window, cx);
    });
    assert_eq!(group_names(&rig.layout()), vec![(id.clone(), "Staging".to_string())]);
    assert!(rig.script.layout_saves.borrow().is_empty(), "debounced");
    rig.advance(300);
    let saved = rig.script.layout_saves.borrow().clone();
    assert_eq!(saved.len(), 1);
    assert_eq!(group_names(&saved[0]), vec![(id, "Staging".to_string())]);
}

#[gpui_kit::test]
fn rename_group_escape_cancels(cx: &mut TestAppContext) {
    let mut rig = standard(cx);
    rig.with_window(|tree, window, cx| {
        assert!(tree.start_rename("g1", window, cx));
        tree.set_rename_text("Changed", window, cx);
        tree.cancel_rename(window, cx);
    });
    let tree = rig.tree.clone();
    rig.cx.update(|_, cx| {
        assert_eq!(tree.read(cx).renaming_id(), None);
        assert_eq!(tree.read(cx).node("g1").unwrap().label, "Prod");
    });
    rig.advance(300);
    assert!(rig.script.layout_saves.borrow().is_empty(), "nothing was edited");

    // Blank and unchanged names do nothing either.
    rig.with_window(|tree, window, cx| {
        tree.start_rename("g1", window, cx);
        tree.set_rename_text("   ", window, cx);
        tree.finish_rename(true, window, cx);
        tree.start_rename("g1", window, cx);
        tree.finish_rename(true, window, cx);
    });
    rig.advance(300);
    assert!(rig.script.layout_saves.borrow().is_empty());
}

#[gpui_kit::test]
fn rename_connection_goes_through_the_backend(cx: &mut TestAppContext) {
    let mut rig = standard(cx);
    rig.with_window(|tree, window, cx| {
        assert!(tree.start_rename("c1", window, cx));
        tree.set_rename_text("  Renamed  ", window, cx);
        tree.finish_rename(true, window, cx);
    });
    assert_eq!(*rig.script.renames.borrow(), vec![("c1".to_string(), "Renamed".to_string())]);
    let tree = rig.tree.clone();
    rig.cx.update(|_, cx| assert_eq!(tree.read(cx).node("c1").unwrap().label, "Renamed"));
    assert!(rig.events.borrow().iter().any(|event| matches!(event, SidebarEvent::ConnectionsChanged)));
    assert!(rig.script.layout_saves.borrow().is_empty(), "a rename does not touch the layout");

    // A failed save keeps the old name.
    *rig.script.rename_result.borrow_mut() = Some(Err("disk full".into()));
    rig.with(|tree, cx| tree.commit_rename("c2", "Nope", cx));
    let tree = rig.tree.clone();
    rig.cx.update(|_, cx| assert_eq!(tree.read(cx).node("c2").unwrap().label, "Conn 2"));
}

#[gpui_kit::test]
fn group_collapsed_flag_persists(cx: &mut TestAppContext) {
    let mut rig = standard(cx);
    assert_eq!(rig.rows(), ["g1", "c1", "c2", "g2", "c3", "c4"]);
    rig.with(|tree, cx| tree.toggle("g1", cx));
    assert_eq!(rig.rows(), ["g1", "g2", "c3", "c4"]);
    rig.advance(300);
    let saved = rig.script.layout_saves.borrow().clone();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0]["groups"][0]["collapsed"], json!(true));

    // After a reload from the saved layout the group is still closed, and toggling opens it.
    let reloaded = saved[0].clone();
    rig.with(|tree, cx| tree.set_connections(configs(), Some(reloaded), Vec::new(), cx));
    assert_eq!(rig.rows(), ["g1", "g2", "c3", "c4"]);
    rig.with(|tree, cx| tree.toggle("g1", cx));
    assert_eq!(rig.rows(), ["g1", "c1", "c2", "g2", "c3", "c4"]);
}

#[gpui_kit::test]
fn collapse_all_collapses_groups_and_nodes(cx: &mut TestAppContext) {
    let mut rig = standard(cx);
    let mut database = TreeNode::new("c4:db", "db", NodeType::Database);
    database.connection_id = Some("c4".into());
    database.database = Some("db".into());
    rig.script.loads.borrow_mut().insert("c4".into(), vec![database]);
    rig.with(|tree, cx| tree.toggle("c4", cx));
    assert!(rig.rows().contains(&"c4:db".to_string()));

    rig.with(|tree, cx| tree.collapse_all(cx));
    assert_eq!(rig.rows(), ["g1", "g2", "c4"]);
    rig.advance(300);
    let saved = rig.script.layout_saves.borrow().clone();
    assert!(saved.last().unwrap()["groups"].as_array().unwrap().iter().all(|group| group["collapsed"] == json!(true)));
}

#[gpui_kit::test]
fn delete_group_keep_connections_moves_them_up(cx: &mut TestAppContext) {
    let mut rig = standard(cx);
    let task = rig.with(|tree, cx| tree.delete_groups(vec!["g1".into()], false, cx));
    let deleted = finish(&mut rig, task).expect("deleted");
    assert!(deleted.is_empty(), "no connection was deleted");

    // `c1`, `c2` take the group's place in order; no connection is lost.
    assert_eq!(rig.rows(), ["c1", "c2", "g2", "c3", "c4"]);
    let layout = rig.layout();
    assert_eq!(order_ids(&layout["order"]), ["c1", "c2", "g2", "c4"]);
    assert_eq!(group_names(&layout), vec![("g2".to_string(), "Dev".to_string())]);
    assert!(rig.script.deleted.borrow().is_empty());
    assert_eq!(rig.script.layout_saves.borrow().len(), 1, "saved at once");
}

#[gpui_kit::test]
fn delete_group_with_connections_deletes_through_the_backend(cx: &mut TestAppContext) {
    let mut rig = standard(cx);
    let task = rig.with(|tree, cx| tree.delete_groups(vec!["g1".into()], true, cx));
    let deleted = finish(&mut rig, task).expect("deleted");
    assert_eq!(deleted, ["c1", "c2"]);
    assert_eq!(*rig.script.deleted.borrow(), vec![vec!["c1".to_string(), "c2".to_string()]]);
    assert_eq!(rig.rows(), ["g2", "c3", "c4"]);
    assert_eq!(order_ids(&rig.layout()["order"]), ["g2", "c4"]);
    // The layout is saved before the connections go, and the reload follows.
    assert!(rig.events.borrow().iter().any(|event| matches!(event, SidebarEvent::ConnectionsChanged)));
}

#[gpui_kit::test]
fn delete_group_dialog_blocks_dismiss_while_deleting(cx: &mut TestAppContext) {
    let mut rig = standard(cx);
    let dialog =
        rig.with_window(|tree, window, cx| tree.request_delete_groups(vec!["g1".into()], window, cx)).expect("dialog");
    rig.cx.update(|_, cx| {
        let dialog = dialog.read(cx);
        assert_eq!(dialog.message().as_ref(), "Delete group \"Prod\" and all of its subgroups? Choose below whether to also delete the connections inside.");
        assert_eq!(dialog.confirm_label().as_ref(), "Delete Group");
        assert!(dialog.dismissable() && !dialog.is_deleting() && !dialog.delete_connections());
    });
    rig.cx.update(|window, cx| {
        dialog.update(cx, |dialog, cx| {
            dialog.set_delete_connections(true, cx);
            dialog.confirm(window, cx);
        });
    });
    rig.cx.update(|_, cx| {
        let dialog = dialog.read(cx);
        assert!(dialog.is_deleting() && !dialog.dismissable(), "Escape and outside clicks are blocked while deleting");
    });
    // The checkbox is locked while deleting.
    rig.cx.update(|_, cx| dialog.update(cx, |dialog, cx| dialog.set_delete_connections(false, cx)));
    rig.cx.update(|_, cx| assert!(dialog.read(cx).delete_connections()));
    rig.cx.run_until_parked();
    rig.cx.update(|_, cx| assert!(!dialog.read(cx).is_deleting(), "done"));
    assert_eq!(*rig.script.deleted.borrow(), vec![vec!["c1".to_string(), "c2".to_string()]]);
}

#[gpui_kit::test]
fn move_to_group_and_ungrouped(cx: &mut TestAppContext) {
    let mut rig = standard(cx);
    rig.with(|tree, cx| tree.move_to_group(vec!["c4".into()], Some("g1".into()), cx));
    assert_eq!(rig.rows(), ["g1", "c1", "c2", "c4", "g2", "c3"]);
    rig.with(|tree, cx| tree.move_to_group(vec!["c1".into(), "c3".into()], None, cx));
    assert_eq!(rig.rows(), ["g1", "c2", "c4", "g2", "c1", "c3"]);
    rig.advance(300);
    assert_eq!(rig.script.layout_saves.borrow().len(), 1);
    // Unknown connections are ignored.
    rig.with(|tree, cx| tree.move_to_group(vec!["nope".into()], Some("g2".into()), cx));
    assert_eq!(rig.rows(), ["g1", "c2", "c4", "g2", "c1", "c3"]);
}

#[gpui_kit::test]
fn move_to_new_group_dialog_requires_name(cx: &mut TestAppContext) {
    let mut rig = standard(cx);
    let dialog = rig.with_window(|tree, window, cx| tree.open_new_group_dialog(vec!["c4".into()], false, window, cx));
    rig.cx.update(|window, cx| {
        dialog.update(cx, |dialog, cx| {
            assert!(!dialog.can_create(cx), "Create is disabled while the name is blank");
            dialog.set_name("   ", window, cx);
            assert!(!dialog.can_create(cx));
            dialog.set_name("  Archive ", window, cx);
            assert!(dialog.can_create(cx));
            assert!(dialog.confirm(window, cx));
        });
    });
    rig.cx.run_until_parked();
    let layout = rig.layout();
    let archive =
        layout["groups"].as_array().unwrap().iter().find(|group| group["name"] == "Archive").expect("the new group");
    let archive_id = archive["id"].as_str().unwrap().to_string();
    assert!(rig.rows().windows(2).any(|pair| pair[0] == archive_id && pair[1] == "c4"));
    // A blank name creates nothing.
    let blank = rig.with_window(|tree, window, cx| tree.open_new_group_dialog(vec!["c1".into()], false, window, cx));
    rig.cx.update(|window, cx| blank.update(cx, |dialog, cx| assert!(!dialog.confirm(window, cx))));
}

// ---------------------------------------------------------------------------------- drag

#[gpui_kit::test]
fn drop_zones_before_after_inside(cx: &mut TestAppContext) {
    let mut rig = standard(cx);
    // On a group row: 10 % is before, 50 % inside, 90 % after.
    assert_eq!(rig.drag_over("c4", "g1", 0.1), Some(("g1".into(), DropPosition::Before)));
    assert_eq!(rig.drag_over("c4", "g1", 0.5), Some(("g1".into(), DropPosition::Inside)));
    assert_eq!(rig.drag_over("c4", "g1", 0.9), Some(("g1".into(), DropPosition::After)));
    // On a connection row there is no inside: 40 % is before, 60 % after.
    assert_eq!(rig.drag_over("c4", "c2", 0.4), Some(("c2".into(), DropPosition::Before)));
    assert_eq!(rig.drag_over("c4", "c2", 0.6), Some(("c2".into(), DropPosition::After)));
    // Not on the dragged row itself.
    assert_eq!(rig.drag_over("c4", "c4", 0.5), None);
    // The line and the ring are drawn on the target.
    rig.drag_over("c4", "g1", 0.5);
    assert!(rig.cx.debug_bounds("sidebar-row-g1-drop-inside").is_some());
    rig.drag_over("c4", "c2", 0.4);
    assert!(rig.cx.debug_bounds("sidebar-row-c2-drop-line").is_some());
}

#[gpui_kit::test]
fn drag_threshold_5px(cx: &mut TestAppContext) {
    let mut rig = standard(cx);
    let start = rig.at("c4", 0.5);
    rig.with(|tree, cx| {
        tree.row_mouse_down("c4", start);
        tree.drag_moved(point(start.x + px(DRAG_THRESHOLD - 0.5), start.y), cx);
        assert!(!tree.is_dragging() && tree.drag_pending());
        tree.drag_moved(point(start.x, start.y + px(DRAG_THRESHOLD)), cx);
        assert!(tree.is_dragging());
    });
    // Only connection and group rows can be dragged.
    let mut database = TreeNode::new("c4:db", "db", NodeType::Database);
    database.connection_id = Some("c4".into());
    database.database = Some("db".into());
    rig.script.loads.borrow_mut().insert("c4".into(), vec![database]);
    rig.with(|tree, cx| {
        tree.drag_cancelled(cx);
        tree.toggle("c4", cx);
        tree.row_mouse_down("c4:db", start);
        assert!(!tree.drag_pending());
    });
}

#[gpui_kit::test]
fn dropping_reorders_and_saves_once(cx: &mut TestAppContext) {
    let mut rig = standard(cx);
    rig.drag_over("c4", "c1", 0.2);
    rig.release();
    assert_eq!(rig.rows(), ["g1", "c4", "c1", "c2", "g2", "c3"]);
    assert!(!rig.with(|tree, _| tree.is_dragging()));
    rig.advance(300);
    assert_eq!(rig.script.layout_saves.borrow().len(), 1);
}

#[gpui_kit::test]
fn multi_drag_moves_selection_together(cx: &mut TestAppContext) {
    let mut rig = standard(cx);
    rig.with(|tree, cx| {
        tree.select("c1", super::SelectModifiers::default(), cx);
        tree.select("c3", super::SelectModifiers { shift: false, toggle: true }, cx);
    });
    // Grabbing a selected row moves every selected row (Vue's `reorderEntries` places them one by one).
    rig.drag_over("c3", "c4", 0.9);
    rig.release();
    let rows = rig.rows();
    assert_eq!(rows[..4], ["g1", "c2", "g2", "c4"]);
    let mut moved = rows[4..].to_vec();
    moved.sort();
    assert_eq!(moved, ["c1", "c3"], "both moved after c4 (their relative order is the layout op's)");

    // Grabbing a row outside the selection moves only that one.
    let mut rig = standard_again(cx);
    rig.with(|tree, cx| {
        tree.select("c1", super::SelectModifiers::default(), cx);
        tree.select("c3", super::SelectModifiers { shift: false, toggle: true }, cx);
    });
    rig.drag_over("c4", "g1", 0.1);
    rig.release();
    assert_eq!(rig.rows(), ["c4", "g1", "c1", "c2", "g2", "c3"]);
}

fn standard_again(cx: &mut TestAppContext) -> Rig {
    standard(cx)
}

#[gpui_kit::test]
fn drag_disabled_while_filtered(cx: &mut TestAppContext) {
    let mut rig = standard(cx);
    rig.with(|tree, _| tree.set_reorder_disabled(true));
    let start = rig.at("c4", 0.5);
    rig.with(|tree, cx| {
        tree.row_mouse_down("c4", start);
        assert!(!tree.drag_pending());
        tree.drag_moved(point(start.x, start.y + px(40.)), cx);
        assert!(!tree.is_dragging());
    });
}

#[gpui_kit::test]
fn move_into_group_only_when_sorted(cx: &mut TestAppContext) {
    let mut rig = rig(cx, configs(), Some(standard_layout()), Vec::new(), json!({"sidebarConnectionSortMode": "asc"}));
    // Before and after hide the manual order, so there is no target; inside still works.
    assert_eq!(rig.drag_over("c4", "g1", 0.1), None);
    assert_eq!(rig.drag_over("c4", "g1", 0.9), None);
    assert_eq!(rig.drag_over("c4", "g1", 0.5), Some(("g1".into(), DropPosition::Inside)));
    rig.release();
    rig.advance(300);
    assert_eq!(rig.script.layout_saves.borrow().len(), 1);
    // A connection dropped into the group it is already in keeps its place (`preserveSameGroupOrder`).
    let before = rig.layout();
    rig.drag_over("c1", "g1", 0.5);
    rig.release();
    assert_eq!(rig.layout(), before);
}

#[gpui_kit::test]
fn auto_scroll_scrolls_the_list_in_the_edge_band(cx: &mut TestAppContext) {
    let configs: Vec<ConnectionConfig> = (1..=40).map(|n| sqlite(&format!("c{n}"), &format!("Conn {n}"))).collect();
    let mut rig = rig(cx, configs, None, Vec::new(), json!({}));
    let list = rig.cx.debug_bounds("sidebar-tree-area").expect("list");
    let start = rig.at("c1", 0.5);
    let near_bottom = point(list.origin.x + px(20.), list.origin.y + list.size.height - px(4.));
    rig.with(|tree, cx| {
        tree.row_mouse_down("c1", start);
        tree.drag_moved(near_bottom, cx);
    });
    rig.advance(200);
    let tree = rig.tree.clone();
    let top = rig.cx.update(|_, cx| tree.read(cx).scroll_top());
    assert!(top > 0., "the list scrolled while the pointer sat in the bottom band");
}

#[gpui_kit::test]
fn layout_saved_once_after_burst(cx: &mut TestAppContext) {
    let mut rig = standard(cx);
    rig.with(|tree, cx| tree.move_to_group(vec!["c4".into()], Some("g1".into()), cx));
    rig.advance(100);
    rig.with(|tree, cx| tree.move_to_group(vec!["c3".into()], Some("g1".into()), cx));
    rig.advance(100);
    rig.with(|tree, cx| tree.move_to_group(vec!["c2".into()], None, cx));
    rig.advance(250);
    assert!(rig.script.layout_saves.borrow().is_empty(), "still inside the debounce window");
    rig.advance(100);
    let saved = rig.script.layout_saves.borrow().clone();
    assert_eq!(saved.len(), 1, "one save for the burst");
    assert_eq!(order_ids(&saved[0]["order"]), ["g1", "g2", "c2"]);
    // A reload arriving before the save lands does not drop the unsaved edit.
    rig.with(|tree, cx| tree.move_to_group(vec!["c4".into()], None, cx));
    rig.with(|tree, cx| tree.set_connections(configs(), Some(standard_layout()), Vec::new(), cx));
    assert!(rig.rows().iter().position(|id| id == "c4") > rig.rows().iter().position(|id| id == "g2"));
    rig.advance(300);
    assert_eq!(rig.script.layout_saves.borrow().len(), 2);
}

// ----------------------------------------------------------------------------------- pins

fn database_rows(script: &Script) {
    let rows: Vec<TreeNode> = ["a", "b", "c"]
        .iter()
        .map(|name| {
            let mut node = TreeNode::new(format!("c4:{name}"), *name, NodeType::Database);
            node.connection_id = Some("c4".into());
            node.database = Some((*name).into());
            node
        })
        .collect();
    script.loads.borrow_mut().insert("c4".into(), rows);
}

#[gpui_kit::test]
fn pin_floats_first_and_persists(cx: &mut TestAppContext) {
    let mut rig = standard(cx);
    database_rows(&rig.script);
    rig.with(|tree, cx| tree.toggle("c4", cx));
    assert_eq!(rig.rows(), ["g1", "c1", "c2", "g2", "c3", "c4", "c4:a", "c4:b", "c4:c"]);

    // Pinning a database floats it first among its siblings and saves the list at once.
    rig.with(|tree, cx| tree.toggle_pin("c4:c", cx));
    assert_eq!(rig.rows()[6..], ["c4:c", "c4:a", "c4:b"]);
    let key_c = pin_key(&TreeNode {
        connection_id: Some("c4".into()),
        database: Some("c".into()),
        ..TreeNode::new("c4:c", "c", NodeType::Database)
    });
    assert_eq!(*rig.script.pin_saves.borrow(), vec![vec![key_c.clone()]]);

    // A second pin goes last among the pins; unpinning puts the row back where the backend had it.
    rig.with(|tree, cx| tree.toggle_pin("c4:a", cx));
    assert_eq!(rig.rows()[6..], ["c4:c", "c4:a", "c4:b"]);
    rig.with(|tree, cx| tree.toggle_pin("c4:c", cx));
    assert_eq!(rig.rows()[6..], ["c4:a", "c4:b", "c4:c"]);

    // A group is pinnable, a connection is not.
    rig.with(|tree, cx| tree.toggle_pin("g2", cx));
    assert_eq!(rig.rows()[..2], ["g2", "c3"], "the pinned group floats to the top");
    let saves = rig.script.pin_saves.borrow().len();
    rig.with(|tree, cx| tree.toggle_pin("c1", cx));
    assert_eq!(rig.script.pin_saves.borrow().len(), saves, "connections cannot be pinned");

    // After a reload with the saved list the pin is still there.
    let saved = rig.script.pin_saves.borrow().last().cloned().unwrap();
    assert!(saved.contains(&"g2".to_string()));
    rig.with(|tree, cx| tree.set_connections(configs(), Some(standard_layout()), saved, cx));
    assert_eq!(rig.rows()[0], "g2");
}

#[gpui_kit::test]
fn pinned_drag_handle_reorders_pins(cx: &mut TestAppContext) {
    let mut rig = standard(cx);
    database_rows(&rig.script);
    rig.with(|tree, cx| tree.toggle("c4", cx));
    for id in ["c4:a", "c4:b", "c4:c"] {
        rig.with(|tree, cx| tree.toggle_pin(id, cx));
    }
    assert_eq!(rig.rows()[6..], ["c4:a", "c4:b", "c4:c"]);
    // Each pinned row carries the handle.
    assert!(rig.cx.debug_bounds("sidebar-row-c4:a-pin").is_some());

    // Dragging `c` by its handle to the top half of `a` moves it first.
    let start = rig.at("c4:c", 0.5);
    let over = rig.at("c4:a", 0.2);
    rig.with(|tree, cx| {
        tree.pinned_mouse_down("c4:c", start);
        tree.drag_moved(over, cx);
        let target = tree.drop_target().expect("a pinned sibling is a target");
        assert_eq!(target.1, DropPosition::Before);
        assert_eq!(tree.drag_kind(), Some(DragKind::Pinned));
    });
    rig.release();
    assert_eq!(rig.rows()[6..], ["c4:c", "c4:a", "c4:b"]);
    let last = rig.script.pin_saves.borrow().last().cloned().unwrap();
    assert_eq!(last.len(), 3);
    assert!(last[0].contains("%22c%22") || last[0].ends_with(&pin_suffix("c")), "{last:?}");

    // An unpinned sibling is not a target.
    rig.with(|tree, cx| tree.toggle_pin("c4:a", cx));
    let start = rig.at("c4:c", 0.5);
    let over = rig.at("c4:a", 0.5);
    rig.with(|tree, cx| {
        tree.pinned_mouse_down("c4:c", start);
        tree.drag_moved(over, cx);
        assert_eq!(tree.drop_target(), None);
    });
}

fn pin_suffix(name: &str) -> String {
    format!("%22{name}%22%2C%22%22%2C%22%22%2C%22database%22")
}

#[gpui_kit::test]
fn refresh_all_reloads_connected_roots(cx: &mut TestAppContext) {
    let mut rig = standard(cx);
    database_rows(&rig.script);
    rig.with(|tree, cx| tree.toggle("c4", cx));
    rig.script.loads.borrow_mut().get_mut("c4").unwrap().push(TreeNode {
        connection_id: Some("c4".into()),
        database: Some("d".into()),
        ..TreeNode::new("c4:d", "d", NodeType::Database)
    });
    rig.with(|tree, cx| tree.refresh_all(cx));
    assert!(rig.rows().contains(&"c4:d".to_string()), "the connected, expanded root was reloaded");
}

/// Runs a task to completion on the test executor.
fn finish<T: 'static>(rig: &mut Rig, task: gpui_kit::Task<T>) -> T {
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    rig.cx.update(|_, cx| {
        cx.spawn(async move |_| {
            *out.borrow_mut() = Some(task.await);
        })
        .detach()
    });
    rig.cx.run_until_parked();
    let result = slot.borrow_mut().take().expect("the task finished");
    result
}
