//! `sidebar::view` tests: rows, the virtualised list and the wiring into the workspace.
//!
//! The tree is drawn over a scripted [`SidebarBackend`], so connecting and loading never touch a
//! database. Geometry is read from the debug selectors every row publishes
//! (`sidebar-row-<id>` plus `-expander`, `-icon`, `-label`, `-count`, `-dot`, `-cancel`, `-error`,
//! `-pin`, …).

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use dbx_core::models::connection::ConnectionConfig;
use futures::channel::oneshot;
use futures::future::BoxFuture;
use gpui_kit::{
    point, px, size, AppContext as _, Entity, Focusable as _, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent,
    Subscription, TestAppContext, VisualTestContext,
};
use serde_json::{json, Value};

use super::{
    row_height, row_paint, RowPaintInput, SelectModifiers, SidebarBackend, SidebarEvent, SidebarTree, ViewSettings,
};
use crate::i18n::{I18n, Locale};
use crate::settings::editor::{EditorSettingsView, Platform};
use crate::sidebar::node::{NodeType, TreeNode};
use crate::sidebar::tables::{self, IconColor, TreeIcon};
use crate::theme::{tree_row, DbxTheme};
use crate::workspace::title_bar::Toast;

// ------------------------------------------------------------------ the scripted backend

#[derive(Default)]
struct Script {
    /// One receiver per scripted connect, in call order; a connect without one succeeds at once.
    connects: RefCell<VecDeque<oneshot::Receiver<Result<String, String>>>>,
    connect_calls: RefCell<Vec<String>>,
    disconnect_calls: RefCell<Vec<String>>,
    /// The node ids whose children were loaded, in call order.
    load_calls: RefCell<Vec<String>>,
    /// The children each node id loads.
    loads: RefCell<HashMap<String, Result<Option<Vec<TreeNode>>, String>>>,
    /// Results handed out first, one per call, before `loads` applies.
    load_queue: RefCell<HashMap<String, VecDeque<Result<Option<Vec<TreeNode>>, String>>>>,
}

struct FakeBackend(Rc<Script>);

impl SidebarBackend for FakeBackend {
    fn connect(&self, config: ConnectionConfig) -> BoxFuture<'static, Result<String, String>> {
        self.0.connect_calls.borrow_mut().push(config.id.clone());
        match self.0.connects.borrow_mut().pop_front() {
            Some(receiver) => Box::pin(async move { receiver.await.unwrap_or_else(|_| Err("dropped".to_string())) }),
            None => Box::pin(async move { Ok(config.id) }),
        }
    }

    fn disconnect(&self, connection_id: String) -> BoxFuture<'static, Result<(), String>> {
        self.0.disconnect_calls.borrow_mut().push(connection_id);
        Box::pin(async { Ok(()) })
    }

    fn load_children(
        &self,
        _config: ConnectionConfig,
        node: TreeNode,
    ) -> BoxFuture<'static, Result<Option<Vec<TreeNode>>, String>> {
        self.0.load_calls.borrow_mut().push(node.id.clone());
        let queued = self.0.load_queue.borrow_mut().get_mut(&node.id).and_then(VecDeque::pop_front);
        let result = queued.unwrap_or_else(|| self.0.loads.borrow().get(&node.id).cloned().unwrap_or(Ok(None)));
        Box::pin(async move { result })
    }
}

fn sqlite(id: &str, name: &str) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": id, "name": name, "db_type": "sqlite", "host": "/tmp/x.sqlite", "port": 0,
        "username": "", "password": "",
    }))
    .expect("sqlite config")
}

fn config_with(id: &str, name: &str, extra: Value) -> ConnectionConfig {
    let mut value = serde_json::to_value(sqlite(id, name)).unwrap();
    for (key, field) in extra.as_object().unwrap() {
        value[key] = field.clone();
    }
    serde_json::from_value(value).expect("config")
}

fn node(id: &str, label: &str, node_type: NodeType, connection: &str) -> TreeNode {
    let mut node = TreeNode::new(id, label, node_type);
    node.connection_id = Some(connection.to_string());
    node
}

/// `c1` → database `db` → `Tables` folder (count 2) → `t1`, `t2` → each with a `Columns` group.
fn standard_tree(script: &Script) {
    let mut database = node("c1:db", "db", NodeType::Database, "c1");
    database.database = Some("db".into());
    script.loads.borrow_mut().insert("c1".into(), Ok(Some(vec![database])));
    let mut folder = node("c1:db:__tables", "tree.tables", NodeType::GroupTables, "c1");
    folder.database = Some("db".into());
    folder.object_count = Some(2);
    script.loads.borrow_mut().insert("c1:db".into(), Ok(Some(vec![folder])));
    let tables: Vec<TreeNode> = ["t1", "t2"]
        .iter()
        .map(|name| {
            let mut table = node(&format!("c1:db:__tables:{name}"), name, NodeType::Table, "c1");
            table.database = Some("db".into());
            table.table_name = Some((*name).into());
            table
        })
        .collect();
    script.loads.borrow_mut().insert("c1:db:__tables".into(), Ok(Some(tables)));
    let mut column = node("c1:db:__tables:t1:id", "id (INTEGER)", NodeType::Column, "c1");
    column.comment = Some("the key".into());
    script.loads.borrow_mut().insert("c1:db:__tables:t1".into(), Ok(Some(vec![column])));
}

fn leak(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

fn bounds(cx: &mut VisualTestContext, selector: String) -> Option<gpui_kit::Bounds<gpui_kit::Pixels>> {
    cx.debug_bounds(leak(selector))
}

fn row_bounds(cx: &mut VisualTestContext, id: &str) -> gpui_kit::Bounds<gpui_kit::Pixels> {
    bounds(cx, format!("sidebar-row-{id}")).unwrap_or_else(|| panic!("row {id} is not painted"))
}

fn part(cx: &mut VisualTestContext, id: &str, suffix: &str) -> Option<gpui_kit::Bounds<gpui_kit::Pixels>> {
    bounds(cx, format!("sidebar-row-{id}-{suffix}"))
}

/// The label's left edge from the row's left edge.
fn label_offset(cx: &mut VisualTestContext, id: &str) -> f32 {
    let row = row_bounds(cx, id);
    let label = part(cx, id, "label").unwrap_or_else(|| panic!("label of {id} is not painted"));
    f32::from(label.origin.x - row.origin.x)
}

struct Harness {
    tree: Entity<SidebarTree>,
    script: Rc<Script>,
    cx: VisualTestContext,
    /// What the tree asked its host for, in order.
    events: Rc<RefCell<Vec<SidebarEvent>>>,
    _events: Subscription,
}

fn harness(cx: &mut TestAppContext, settings: Value, dark: bool, width: f32, height: f32) -> Harness {
    let script = Rc::new(Script::default());
    standard_tree(&script);
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(I18n::new(Locale::En));
        cx.set_global(EditorSettingsView::from_stored(Some(&settings), Platform::current()));
        cx.set_global(if dark { DbxTheme::dark() } else { DbxTheme::light() });
    });
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let backend = FakeBackend(script.clone());
    let window = cx.add_window(move |window, cx| {
        let tree = cx.new(|cx| SidebarTree::with_backend(Rc::new(backend), window, cx));
        *out.borrow_mut() = Some(tree.clone());
        gpui_kit::component::Root::new(tree, window, cx)
    });
    let tree = slot.borrow_mut().take().expect("tree");
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    let subscription =
        cx.update(|cx| cx.subscribe(&tree, move |_, event: &SidebarEvent, _| sink.borrow_mut().push(event.clone())));
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(width), px(height)));
    Harness { tree, script, cx, events, _events: subscription }
}

impl Harness {
    fn set_connections(&mut self, configs: Vec<ConnectionConfig>, layout: Option<Value>) {
        let tree = self.tree.clone();
        self.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.set_connections(configs, layout, Vec::new(), cx)));
        self.cx.run_until_parked();
    }

    fn toggle(&mut self, id: &str) {
        let tree = self.tree.clone();
        self.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.toggle(id, cx)));
        self.cx.run_until_parked();
    }

    /// Connects `c1` and opens `db` and `Tables`.
    fn open_standard(&mut self) {
        self.set_connections(vec![sqlite("c1", "One")], None);
        for id in ["c1", "c1:db", "c1:db:__tables"] {
            self.toggle(id);
        }
    }

    fn read<R>(&mut self, read: impl FnOnce(&SidebarTree) -> R) -> R {
        let tree = self.tree.clone();
        self.cx.update(|_, cx| read(tree.read(cx)))
    }

    fn click(&mut self, selector: String) {
        let at = bounds(&mut self.cx, selector.clone()).unwrap_or_else(|| panic!("{selector} is not painted")).center();
        self.cx.simulate_click(at, Modifiers::none());
        self.cx.run_until_parked();
    }
}

// ------------------------------------------------------------------ geometry

/// TI:937 and TI:1506-1555: `padding-left = depth * indent + 8`, then the expander (`-m-0.5 h-4 w-4`,
/// 12 px of layout) or a 14 px spacer, `gap-2`, the 14 px icon, `gap-2`. The brief counts the
/// expander as 16 px; the Vue `-m-0.5` margins make it 12, so an expandable row's label sits 2 px
/// left of a leaf's. Vue wins.
#[gpui_kit::test]
fn rows_are_28px_with_vue_indent(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 320., 800.);
    h.open_standard();
    h.toggle("c1:db:__tables:t1");
    for (depth, id) in [(0., "c1"), (1., "c1:db"), (2., "c1:db:__tables")] {
        assert_eq!(row_bounds(&mut h.cx, id).size.height, px(28.), "{id}");
        assert_eq!(label_offset(&mut h.cx, id), depth * 16. + 8. + 12. + 8. + 14. + 8., "{id} (expandable)");
        let expander = part(&mut h.cx, id, "expander").expect("expander");
        assert_eq!((expander.size.width, expander.size.height), (px(16.), px(16.)));
        assert_eq!(part(&mut h.cx, id, "icon").unwrap().size.width, px(14.));
    }
    // A leaf (the column, depth 4) keeps a 14 px spacer.
    let leaf = "c1:db:__tables:t1:id";
    assert_eq!(row_bounds(&mut h.cx, leaf).size.height, px(28.));
    assert_eq!(label_offset(&mut h.cx, leaf), 4. * 16. + 8. + 14. + 8. + 14. + 8.);
    assert!(part(&mut h.cx, leaf, "expander").is_none());
    assert_eq!(part(&mut h.cx, leaf, "spacer").unwrap().size.width, px(14.));
}

#[test]
fn row_height_grows_with_the_font() {
    assert_eq!(row_height(14.), 28.);
    assert_eq!(row_height(9.), 28.);
    assert_eq!(row_height(16.), 28.);
    assert!(row_height(24.) > 28.);
}

#[gpui_kit::test]
fn indent_and_font_follow_settings(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({ "sidebarIndent": 24, "sidebarFontSize": 16 }), false, 360., 800.);
    h.open_standard();
    for (depth, id) in [(0., "c1"), (1., "c1:db"), (2., "c1:db:__tables")] {
        assert_eq!(label_offset(&mut h.cx, id), depth * 24. + 8. + 12. + 8. + 14. + 8., "{id}");
    }
    assert_eq!(row_bounds(&mut h.cx, "c1").size.height, px(28.));
    // The root font size is 16 px with a 1.25 line box (CT:110).
    assert_eq!(part(&mut h.cx, "c1", "label").unwrap().size.height, px(20.));
    let settings = h.cx.update(|_, cx| ViewSettings::read(cx));
    assert_eq!((settings.indent, settings.font_size), (24., 16.));

    // Out-of-range values are clamped (`normalizeSidebarIndent` 4..32, `normalizeSidebarFontSize` 9..24).
    let null = Value::Null;
    let clamped = ViewSettings::from_lookup(|key| (key == "sidebarIndent").then_some(&null));
    let huge = json!(500);
    assert_eq!(ViewSettings::from_lookup(|key| (key == "sidebarIndent").then_some(&huge)).indent, 32.);
    assert_eq!(clamped.indent, 16.);
}

// ------------------------------------------------------------------ expander, icon, dots

#[gpui_kit::test]
fn expander_chevron_spinner_and_leaf_spacer(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 320., 800.);
    h.set_connections(vec![sqlite("c1", "One")], None);
    let (sender, receiver) = oneshot::channel();
    h.script.connects.borrow_mut().push_back(receiver);
    h.toggle("c1");
    // Connecting: the expander shows the spinner.
    assert!(part(&mut h.cx, "c1", "spinner").is_some());
    assert!(part(&mut h.cx, "c1", "chevron-right").is_none());
    sender.send(Ok("c1".into())).unwrap();
    h.cx.run_until_parked();
    assert!(part(&mut h.cx, "c1", "spinner").is_none());
    assert!(part(&mut h.cx, "c1", "chevron-down").is_some());
    h.toggle("c1:db");
    h.toggle("c1:db");
    assert!(part(&mut h.cx, "c1:db", "chevron-right").is_some(), "collapsed");
    h.toggle("c1:db");
    h.toggle("c1:db:__tables");
    h.toggle("c1:db:__tables:t1");
    assert!(part(&mut h.cx, "c1:db:__tables:t1:id", "spacer").is_some());
}

#[test]
fn icons_follow_ti_table() {
    let mut database = TreeNode::new("c1:db", "db", NodeType::Database);
    database.database = Some("db".into());
    let yellow = tables::palette("yellow-500").unwrap();
    match tables::icon_info(&database, false, false, Some("postgres")) {
        TreeIcon::Lucide(info) => {
            assert_eq!(info.icon, crate::icons::IconName::Database);
            assert_eq!(info.color, IconColor::Rgb(yellow));
        }
        other => panic!("{other:?}"),
    }
    let schema = TreeNode::new("c1:db:s", "s", NodeType::Schema);
    let TreeIcon::Lucide(open) = tables::icon_info(&schema, true, false, Some("postgres")) else { panic!() };
    assert_eq!(open.icon, crate::icons::IconName::FolderOpen);
    let view = TreeNode::new("c1:db:v", "v", NodeType::View);
    let TreeIcon::Lucide(view) = tables::icon_info(&view, false, false, Some("postgres")) else { panic!() };
    assert_eq!(view.icon, crate::icons::IconName::Eye);
    assert_eq!(view.color, IconColor::Rgb(tables::palette("purple-500").unwrap()));
    // The connection row uses the connection's own database icon.
    let connection = TreeNode::new("c1", "One", NodeType::Connection);
    assert_eq!(tables::icon_info(&connection, false, false, None), TreeIcon::Database);
}

/// A database that is not open yet is dimmed (`text-muted-foreground/65`, TI:950-957), and open
/// once its children are loaded (the green dot appears with it).
#[gpui_kit::test]
fn database_dot_follows_loaded_children(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 320., 800.);
    h.set_connections(vec![sqlite("c1", "One")], None);
    h.toggle("c1");
    assert!(part(&mut h.cx, "c1:db", "open-dot").is_none());
    h.toggle("c1:db");
    assert!(part(&mut h.cx, "c1:db", "open-dot").is_some());
}

#[gpui_kit::test]
fn connected_dot_and_cancel_button(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 320., 800.);
    h.set_connections(vec![sqlite("c1", "One")], None);
    assert!(part(&mut h.cx, "c1", "dot").is_none());
    let (sender, receiver) = oneshot::channel();
    h.script.connects.borrow_mut().push_back(receiver);
    h.toggle("c1");
    assert!(part(&mut h.cx, "c1", "spinner").is_some());
    let cancel = part(&mut h.cx, "c1", "cancel").expect("cancel button");
    assert_eq!((cancel.size.width, cancel.size.height), (px(16.), px(16.)));
    h.click("sidebar-row-c1-cancel".into());
    assert!(part(&mut h.cx, "c1", "cancel").is_none());
    assert_eq!(*h.script.disconnect_calls.borrow(), ["c1"]);
    // The late success of the cancelled attempt is ignored and closed again.
    sender.send(Ok("c1".into())).unwrap();
    h.cx.run_until_parked();
    assert!(part(&mut h.cx, "c1", "dot").is_none());
    assert!(h.read(|tree| tree.connected_ids().is_empty()));
    assert_eq!(h.script.disconnect_calls.borrow().len(), 2);

    // A normal connect shows the dot.
    h.toggle("c1");
    assert!(part(&mut h.cx, "c1", "dot").is_some());
    assert!(part(&mut h.cx, "c1", "cancel").is_none());
    assert_eq!(h.read(|tree| tree.connected_ids().len()), 1);
    assert_eq!(part(&mut h.cx, "c1", "dot").unwrap().size.width, px(6.));
}

#[gpui_kit::test]
fn error_indicator_after_failed_connect(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 320., 800.);
    h.set_connections(vec![sqlite("c1", "One")], None);
    let (sender, receiver) = oneshot::channel();
    h.script.connects.borrow_mut().push_back(receiver);
    h.toggle("c1");
    sender.send(Err("password authentication failed".into())).unwrap();
    h.cx.run_until_parked();
    let error = part(&mut h.cx, "c1", "error").expect("error indicator");
    assert_eq!((error.size.width, error.size.height), (px(16.), px(16.)));
    assert!(part(&mut h.cx, "c1", "dot").is_none());
    assert!(!h.read(|tree| tree.state().expanded.contains("c1")), "the expansion rolled back");
    // `connection.connectFailed {message}`, shown for 5000 ms.
    let toast = h.cx.update(|_, cx| Toast::message(cx)).expect("toast");
    assert!(toast.starts_with("Connection failed:"), "{toast}");
    assert!(toast.contains("password authentication failed"), "{toast}");
    // A retry clears the indicator while connecting.
    h.toggle("c1");
    assert!(part(&mut h.cx, "c1", "error").is_none());
}

/// A welcome quick start that fails leaves nothing behind: the next normal toggle connects and
/// opens the row (in Vue the quick start never touches the tree's toggle path).
#[gpui_kit::test]
fn failed_quick_start_does_not_keep_the_next_connect_quiet(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 320., 800.);
    h.set_connections(vec![sqlite("c1", "One")], None);
    let (sender, receiver) = oneshot::channel();
    h.script.connects.borrow_mut().push_back(receiver);
    let tree = h.tree.clone();
    h.cx.update(|_, cx| {
        tree.update(cx, |tree, cx| {
            tree.set_active_connection("c1", cx);
            tree.connect_quietly("c1", cx);
        })
    });
    sender.send(Err("password authentication failed".into())).unwrap();
    h.cx.run_until_parked();
    assert!(!h.read(|tree| tree.state().connected.contains("c1")));
    h.toggle("c1");
    assert!(h.read(|tree| tree.state().connected.contains("c1")));
    assert!(h.read(|tree| tree.state().expanded.contains("c1")), "the row opens with its children");
}

// ------------------------------------------------------------------ paint rules

fn input(theme: &DbxTheme) -> RowPaintInput {
    RowPaintInput {
        dark: theme.dark,
        foreground: theme.foreground,
        accent: theme.accent,
        sidebar_accent: theme.sidebar_accent,
        warning_bg: theme.warning_bg,
        is_connection_row: true,
        tint: Some([255, 0, 0]),
        active_scope: false,
        selected: false,
        focused: false,
        selection_set: false,
        highlighted: false,
    }
}

fn alpha_of(color: Option<gpui_kit::Rgba>) -> f32 {
    let color = color.expect("a fill");
    assert_eq!((color.r, color.g, color.b), (1., 0., 0.), "the connection colour");
    color.a
}

#[test]
fn connection_colour_tint_alphas() {
    let theme = DbxTheme::light();
    let mut paint = input(&theme);
    assert_eq!(alpha_of(row_paint(&paint).background), 0.08);
    assert_eq!(alpha_of(row_paint(&paint).hover), 0.16);
    paint.active_scope = true;
    assert_eq!(alpha_of(row_paint(&paint).background), 0.14);
    assert_eq!(alpha_of(row_paint(&paint).hover), 0.20);
    paint.active_scope = false;
    paint.selected = true;
    assert_eq!(alpha_of(row_paint(&paint).background), 0.18);
    assert_eq!(row_paint(&paint).hover, None, "the row's own hover is forced transparent");
    paint.focused = true;
    assert_eq!(alpha_of(row_paint(&paint).background), 0.22);
    // A focused multi-selection keeps the unfocused tint and draws the ring.
    paint.selection_set = true;
    let multi = row_paint(&paint);
    assert_eq!(alpha_of(multi.background), 0.18);
    assert!(multi.ring.is_some());
}

#[test]
fn selected_colours_light_and_dark() {
    for (theme, plain, focused) in [
        (DbxTheme::light(), (235., 235., 235.), (211., 227., 245.)),
        (DbxTheme::dark(), (36., 36., 36.), (33., 60., 89.)),
    ] {
        let mut paint = input(&theme);
        paint.tint = None;
        paint.is_connection_row = false;
        // Hover is `hover:bg-accent` on objects, `hover:bg-sidebar-accent` on connections.
        assert_eq!(row_paint(&paint).background, None);
        assert_eq!(row_paint(&paint).hover, Some(theme.accent));
        paint.is_connection_row = true;
        assert_eq!(row_paint(&paint).hover, Some(theme.sidebar_accent));

        paint.selected = true;
        let rgb = |color: gpui_kit::Rgba| (color.r * 255., color.g * 255., color.b * 255.);
        let near = |left: (f32, f32, f32), right: (f32, f32, f32)| {
            (left.0 - right.0).abs() < 0.01 && (left.1 - right.1).abs() < 0.01 && (left.2 - right.2).abs() < 0.01
        };
        let unfocused = row_paint(&paint);
        assert!(near(rgb(unfocused.background.unwrap()), plain), "unfocused {:?}", unfocused.background);
        assert_eq!(unfocused.hover, None);
        assert_eq!(unfocused.ring, None);
        paint.focused = true;
        let blue = row_paint(&paint);
        assert!(near(rgb(blue.background.unwrap()), focused), "focused {:?}", blue.background);
        // Multi-selection with focus: the neutral fill plus the ring at foreground 14 % / 18 %.
        paint.selection_set = true;
        let multi = row_paint(&paint);
        assert!(near(rgb(multi.background.unwrap()), plain));
        let ring = multi.ring.expect("ring");
        assert_eq!(ring.a, tree_row::selection_ring_alpha(theme.dark));
        assert_eq!(ring.a, if theme.dark { 0.18 } else { 0.14 });
        // The locate highlight wins.
        paint.highlighted = true;
        assert_eq!(row_paint(&paint).background, Some(theme.warning_bg));
    }
}

#[test]
fn connection_colours_parse_like_hex_to_rgba() {
    use super::row::parse_connection_color as parse;
    assert_eq!(parse("#ff0000"), Some([255, 0, 0]));
    assert_eq!(parse("#f00"), Some([255, 0, 0]));
    assert_eq!(parse("ff8000"), Some([255, 128, 0]));
    assert_eq!(parse("rgb(1, 2, 3)"), Some([1, 2, 3]));
    assert_eq!(parse("rgba(1,2,3,0.5)"), Some([1, 2, 3]));
    assert_eq!(parse("red"), None);
    assert_eq!(parse(""), None);
}

// ------------------------------------------------------------------ right-hand items

#[gpui_kit::test]
fn folder_count_and_default_badges(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 360., 800.);
    h.set_connections(vec![config_with("c1", "One", json!({ "database": "db", "default_schema": "main" }))], None);
    for id in ["c1", "c1:db", "c1:db:__tables"] {
        h.toggle(id);
    }
    // `text-[10px]` muted count, after the folder label.
    let label = part(&mut h.cx, "c1:db:__tables", "label").unwrap();
    let count = part(&mut h.cx, "c1:db:__tables", "count").expect("count");
    assert!(count.left() > label.right());
    // 10 px text under the root's `line-height: 1.25` is a 12.5 px line box, as in Vue (not rounded).
    assert!((f32::from(count.size.height) - 12.5).abs() < 0.6, "count height {:?}", count.size.height);
    // The database named in `config.database` carries the "Default" badge (`editor.defaultDatabase`).
    let badge = part(&mut h.cx, "c1:db", "default-db").expect("Default DB badge");
    assert_eq!(badge.size.height, px(16.));
    assert!(part(&mut h.cx, "c1:db:__tables", "default-db").is_none());
    assert!(part(&mut h.cx, "c1", "default-db").is_none());
}

#[gpui_kit::test]
fn trailing_comment_inline(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 420., 800.);
    h.open_standard();
    h.toggle("c1:db:__tables:t1");
    let id = "c1:db:__tables:t1:id";
    let label = part(&mut h.cx, id, "label").unwrap();
    let comment = part(&mut h.cx, id, "comment").expect("comment");
    // `ml-4` after the label; 0.85em of the 14 px root, line-height 1.25.
    assert!(comment.left() >= label.right() + px(16.) - px(0.5), "{comment:?} {label:?}");
    // 14.875 px line box; GPUI snaps text line heights to whole pixels (15), so allow the rounding.
    assert!(
        (f32::from(comment.size.height) - 14. * 0.85 * 1.25).abs() <= 0.5,
        "comment height {:?}",
        comment.size.height
    );
    // `paddingRight: 12px` while a comment shows.
    let row = row_bounds(&mut h.cx, id);
    assert!(row.right() - comment.right() >= px(12.) - px(0.5));

    let settings = ViewSettings::default();
    let mut column = TreeNode::new("c", "id", NodeType::Column);
    column.meta = Some(json!({ "comment": "meta comment" }));
    column.comment = Some("node comment".into());
    assert_eq!(super::row::trailing_comment(&column, &settings).as_deref(), Some("meta comment"));
    column.meta = Some(json!({ "comment": "" }));
    assert_eq!(super::row::trailing_comment(&column, &settings), None, "an empty meta comment hides it");
    column.meta = Some(json!({}));
    assert_eq!(super::row::trailing_comment(&column, &settings).as_deref(), Some("node comment"));
    let mut connection = TreeNode::new("c1", "One", NodeType::Connection);
    connection.comment = Some("note".into());
    assert_eq!(super::row::trailing_comment(&connection, &settings), None, "notes need sidebarShowConnectionNotes");
    let shown = ViewSettings { show_connection_notes: true, ..ViewSettings::default() };
    assert_eq!(super::row::trailing_comment(&connection, &shown).as_deref(), Some("note"));
    let hidden = ViewSettings { info_mode: super::ObjectInfoMode::Hidden, ..shown };
    assert_eq!(super::row::trailing_comment(&connection, &hidden), None);
}

#[test]
fn hidden_table_prefixes_shorten_names() {
    let prefixes = vec!["app_".to_string(), "app_core_".to_string()];
    assert_eq!(super::display_table_name("app_core_users", &prefixes), "...users");
    assert_eq!(super::display_table_name("app_users", &prefixes), "...users");
    assert_eq!(super::display_table_name("app_", &prefixes), "app_", "a name equal to the prefix is kept");
    assert_eq!(super::display_table_name("users", &prefixes), "users");
}

// ------------------------------------------------------------------ the virtualised list

#[gpui_kit::test]
fn ten_thousand_rows_render_only_visible(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 320., 800.);
    let tables: Vec<TreeNode> = (0..10_000)
        .map(|i| {
            let mut table = node(&format!("c1:db:__tables:t{i}"), &format!("t{i}"), NodeType::Table, "c1");
            table.database = Some("db".into());
            table
        })
        .collect();
    h.script.loads.borrow_mut().insert("c1:db:__tables".into(), Ok(Some(tables)));
    h.open_standard();
    let rows = h.read(|tree| tree.flat_rows());
    assert_eq!(rows.len(), 3 + 10_000);
    let painted = |h: &mut Harness| {
        let ids: Vec<String> = h.read(|tree| tree.flat_rows().into_iter().map(|row| row.id).collect());
        ids.iter().filter(|id| bounds(&mut h.cx, format!("sidebar-row-{id}")).is_some()).count()
    };
    let at_top = painted(&mut h);
    assert!(at_top > 20 && at_top < 60, "{at_top} rows painted");
    assert!(bounds(&mut h.cx, "sidebar-row-c1:db:__tables:t9999".into()).is_none());

    let scroll = h.read(|tree| tree.scroll.clone());
    scroll.scroll_to_item(rows.len() - 1, gpui_kit::ScrollStrategy::Bottom);
    h.cx.update(|_, cx| h.tree.update(cx, |_, cx| cx.notify()));
    h.cx.run_until_parked();
    assert!(bounds(&mut h.cx, "sidebar-row-c1:db:__tables:t9999".into()).is_some(), "the last row paints");
    let at_end = painted(&mut h);
    assert!(at_end > 20 && at_end < 60, "{at_end} rows painted");
}

#[gpui_kit::test]
fn sticky_database_header(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 320., 400.);
    let tables: Vec<TreeNode> =
        (0..100).map(|i| node(&format!("c1:db:__tables:t{i}"), &format!("t{i}"), NodeType::Table, "c1")).collect();
    h.script.loads.borrow_mut().insert("c1:db:__tables".into(), Ok(Some(tables)));
    h.open_standard();
    assert!(bounds(&mut h.cx, "sidebar-sticky-c1:db".into()).is_none(), "nothing sticks at the top");

    let scroll = h.read(|tree| tree.scroll.clone());
    scroll.0.borrow().base_handle.set_offset(point(px(0.), px(-(50. * 28.))));
    h.cx.update(|_, cx| h.tree.update(cx, |_, cx| cx.notify()));
    h.cx.run_until_parked();
    // The database row is painted again at the top of the list, over the scrolled rows.
    // The overlay sits in `sidebar-tree-area`, below the 32 px search row (not at the tree root).
    let list_top = bounds(&mut h.cx, "sidebar-tree-area".into()).unwrap().origin.y;
    let sticky = bounds(&mut h.cx, "sidebar-sticky-c1:db".into()).expect("sticky database row");
    assert_eq!(sticky.origin.y, list_top);
    assert_eq!(sticky.size.height, px(28.));
    assert!(bounds(&mut h.cx, "sidebar-row-c1:db".into()).is_none(), "the real row scrolled away");
    // The sticky copy has the database's depth (1).
    let offset = part_sticky(&mut h.cx, "c1:db");
    assert_eq!(offset, 16. + 8. + 12. + 8. + 14. + 8.);
}

fn part_sticky(cx: &mut VisualTestContext, id: &str) -> f32 {
    let row = bounds(cx, format!("sidebar-sticky-{id}")).unwrap();
    let label = bounds(cx, format!("sidebar-sticky-{id}-label")).unwrap();
    f32::from(label.origin.x - row.origin.x)
}

#[gpui_kit::test]
fn tooltip_only_when_label_overflows(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 260., 800.);
    let long = "an_extremely_long_table_name_that_cannot_possibly_fit_in_a_260_pixel_sidebar".to_string();
    let tables = vec![
        node("c1:db:__tables:short", "short", NodeType::Table, "c1"),
        node("c1:db:__tables:long", &long, NodeType::Table, "c1"),
    ];
    h.script.loads.borrow_mut().insert("c1:db:__tables".into(), Ok(Some(tables)));
    h.open_standard();
    assert_eq!(h.read(|tree| tree.label_overflowing("c1:db:__tables:short")), Some(false));
    assert_eq!(h.read(|tree| tree.label_overflowing("c1:db:__tables:long")), Some(true));
    // `sidebarShowTooltips` off: Vue's tooltip is disabled (the setting reads false).
    let no = Value::Bool(false);
    let off = ViewSettings::from_lookup(|key| (key == "sidebarShowTooltips").then_some(&no));
    assert!(!off.show_tooltips);
}

/// Hovers `row` long enough for the tooltip delay, and reports whether the detail card renders.
fn hover_shows_detail_card(h: &mut Harness, row: &str) -> bool {
    let center = row_bounds(&mut h.cx, row).center();
    h.cx.simulate_mouse_move(center, None, Modifiers::none());
    h.cx.executor().advance_clock(std::time::Duration::from_secs(2));
    h.cx.run_until_parked();
    h.cx.simulate_mouse_move(center + point(px(1.), px(0.)), None, Modifiers::none());
    h.cx.run_until_parked();
    bounds(&mut h.cx, "sidebar-detail-card".into()).is_some()
}

/// A5 (`TreeItem.vue:1477-1504`): a connection row's hover shows the detail card while
/// `sidebarShowTooltips` is on, and no tooltip at all while it is off.
#[gpui_kit::test]
fn tooltip_detail_card_when_enabled(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({ "sidebarShowTooltips": true }), false, 320., 800.);
    h.set_connections(vec![sqlite("c1", "One")], None);
    assert!(hover_shows_detail_card(&mut h, "c1"), "the card shows with the setting on");
}

#[gpui_kit::test]
fn tooltip_detail_card_hidden_when_disabled(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({ "sidebarShowTooltips": false }), false, 320., 800.);
    h.set_connections(vec![sqlite("c1", "One")], None);
    assert!(!hover_shows_detail_card(&mut h, "c1"), "no tooltip with the setting off");
}

#[gpui_kit::test]
fn empty_state_when_no_connections(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 320., 800.);
    h.cx.run_until_parked();
    let empty = bounds(&mut h.cx, "sidebar-empty".into()).expect("empty state");
    // `px-3 py-8 text-xs`: 32 + 16 + 32 tall.
    assert_eq!(empty.size.height, px(80.));
    h.set_connections(vec![sqlite("c1", "One")], None);
    assert!(bounds(&mut h.cx, "sidebar-empty".into()).is_none());
    assert!(bounds(&mut h.cx, "sidebar-row-c1".into()).is_some());
    h.set_connections(Vec::new(), None);
    assert!(bounds(&mut h.cx, "sidebar-empty".into()).is_some());
}

#[gpui_kit::test]
fn collapse_all_and_selection(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 320., 800.);
    h.open_standard();
    // A plain click on a database selects it and, with the default single activation, toggles it
    // (`row_action(database) = Toggle`), so it collapses; opening it again restores the rows.
    h.click("sidebar-row-c1:db".into());
    assert_eq!(h.read(|tree| tree.state().selected.clone()).as_deref(), Some("c1:db"));
    assert_eq!(h.read(|tree| tree.flat_rows().len()), 2);
    h.toggle("c1:db");
    assert_eq!(h.read(|tree| tree.flat_rows().len()), 5);
    let tree = h.tree.clone();
    h.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.collapse_all(cx)));
    h.cx.run_until_parked();
    assert_eq!(h.read(|tree| tree.flat_rows().len()), 1);
}

#[gpui_kit::test]
fn collapse_during_load_rolls_back_the_expansion(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 320., 800.);
    h.set_connections(vec![sqlite("c1", "One")], None);
    h.toggle("c1");
    assert!(h.read(|tree| tree.state().expanded.contains("c1")));
    // A refresh that is still loading, collapsed meanwhile, drops its result.
    let tree = h.tree.clone();
    h.cx.update(|_, cx| {
        tree.update(cx, |tree, cx| {
            tree.refresh_node("c1", cx);
            tree.toggle("c1", cx);
        })
    });
    h.cx.run_until_parked();
    let expanded = h.read(|tree| tree.state().expanded.contains("c1"));
    assert!(!expanded);
    assert!(!h.read(|tree| tree.state().loading.contains("c1")));
}

/// Two loads of one row started back to back: only the newest result applies (`beginTreeNodeLoad`
/// supersedes the first, so a late result never overwrites newer rows).
#[gpui_kit::test]
fn stale_load_result_is_dropped(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 320., 800.);
    h.set_connections(vec![sqlite("c1", "One")], None);
    h.toggle("c1");
    let old = node("c1:old", "old", NodeType::Database, "c1");
    let new = node("c1:new", "new", NodeType::Database, "c1");
    h.script.load_queue.borrow_mut().insert("c1".into(), VecDeque::from([Ok(Some(vec![old])), Ok(Some(vec![new]))]));
    let tree = h.tree.clone();
    h.cx.update(|_, cx| {
        tree.update(cx, |tree, cx| {
            tree.refresh_node("c1", cx);
            tree.refresh_node("c1", cx);
        })
    });
    h.cx.run_until_parked();
    let rows: Vec<String> = h.read(|tree| tree.flat_rows().into_iter().map(|row| row.id).collect());
    assert_eq!(rows, ["c1", "c1:new"], "the superseded result changed nothing");
    assert!(!h.read(|tree| tree.state().loading.contains("c1")));
}

// ------------------------------------------------------------------ Task 6: clicks, keys, selection

const T1: &str = "c1:db:__tables:t1";
const T2: &str = "c1:db:__tables:t2";

fn with(modifiers: impl FnOnce(&mut Modifiers)) -> Modifiers {
    let mut value = Modifiers::none();
    modifiers(&mut value);
    value
}

fn toggle_mod() -> SelectModifiers {
    SelectModifiers { toggle: true, shift: false }
}

impl Harness {
    /// One mouse press and release at the centre of `selector`; `click_count` is the OS click count.
    fn click_with(&mut self, selector: &str, modifiers: Modifiers, click_count: usize) {
        let at =
            bounds(&mut self.cx, selector.to_string()).unwrap_or_else(|| panic!("{selector} is not painted")).center();
        self.cx.simulate_event(MouseDownEvent {
            position: at,
            modifiers,
            button: MouseButton::Left,
            click_count,
            first_mouse: false,
        });
        self.cx.simulate_event(MouseUpEvent { position: at, modifiers, button: MouseButton::Left, click_count });
    }

    fn row_click(&mut self, id: &str, modifiers: Modifiers, click_count: usize) {
        self.click_with(&format!("sidebar-row-{id}"), modifiers, click_count);
    }

    fn events(&self) -> Vec<SidebarEvent> {
        self.events.borrow().clone()
    }

    fn clear_events(&self) {
        self.events.borrow_mut().clear();
    }

    fn select(&mut self, id: &str, modifiers: SelectModifiers) {
        let tree = self.tree.clone();
        self.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.select(id, modifiers, cx)));
    }

    fn keys(&mut self, keystrokes: &str) {
        let tree = self.tree.clone();
        self.cx.update(|window, cx| {
            let focus = tree.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        self.cx.simulate_keystrokes(keystrokes);
    }

    fn selected(&mut self) -> Option<String> {
        self.read(|tree| tree.state().selected.clone())
    }

    fn selection(&mut self) -> Vec<String> {
        self.read(|tree| tree.selected_ids().to_vec())
    }

    fn expanded(&mut self, id: &str) -> bool {
        self.read(|tree| tree.state().expanded.contains(id))
    }

    fn clipboard(&mut self) -> Option<String> {
        self.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
    }

    fn type_search(&mut self) -> String {
        self.read(|tree| tree.type_search_query().to_string())
    }
}

fn open_data_events(events: &[SidebarEvent]) -> Vec<(String, bool, bool)> {
    events
        .iter()
        .filter_map(|event| match event {
            SidebarEvent::OpenData { node, new_tab, preview } => Some((node.id.clone(), *new_tab, *preview)),
            _ => None,
        })
        .collect()
}

/// RH:1073-1099 with `sidebarActivation = "single"`: a click on a connection toggles it, and a
/// connection that is not connected connects first.
#[gpui_kit::test]
fn single_click_toggles_connection_and_connects(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 320., 800.);
    h.set_connections(vec![sqlite("c1", "One")], None);
    h.row_click("c1", Modifiers::none(), 1);
    assert_eq!(*h.script.connect_calls.borrow(), ["c1"]);
    assert!(h.expanded("c1"));
    assert!(h.read(|tree| tree.connected_ids().contains("c1")));
    assert_eq!(h.selected().as_deref(), Some("c1"));
    h.row_click("c1", Modifiers::none(), 1);
    assert!(!h.expanded("c1"));
    assert_eq!(h.script.connect_calls.borrow().len(), 1);
}

/// A table click opens its data (a preview, `scheduleOpenData`); with the `openDataInNewTab`
/// modifier (Alt) it opens in a new tab at once (TI:1435-1443). A double click opens once.
#[gpui_kit::test]
fn single_click_table_emits_open_data(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 320., 800.);
    h.open_standard();
    h.row_click(T1, Modifiers::none(), 1);
    assert_eq!(open_data_events(&h.events()), [(T1.to_string(), false, true)]);
    h.clear_events();
    h.row_click(T1, with(|m| m.alt = true), 1);
    assert_eq!(open_data_events(&h.events()), [(T1.to_string(), true, false)]);
    h.clear_events();
    h.row_click(T2, Modifiers::none(), 1);
    h.row_click(T2, Modifiers::none(), 2);
    assert_eq!(open_data_events(&h.events()), [(T2.to_string(), false, true)]);
    h.clear_events();
    h.row_click(T2, with(|m| m.alt = true), 2);
    assert!(open_data_events(&h.events()).is_empty());
}

/// A double click on a connection opens the database browser when the driver has one; the
/// second click does not toggle the connection again (`clickDetail > 1`).
#[gpui_kit::test]
fn double_click_connection_emits_database_browser(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 320., 800.);
    let redis = config_with("c2", "Cache", json!({ "db_type": "redis" }));
    h.set_connections(vec![sqlite("c1", "One"), redis], None);
    h.row_click("c1", Modifiers::none(), 1);
    h.row_click("c1", Modifiers::none(), 2);
    let browser: Vec<String> = h
        .events()
        .iter()
        .filter_map(|event| match event {
            SidebarEvent::OpenDatabaseBrowser { connection_id } => Some(connection_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(browser, ["c1"]);
    assert!(h.expanded("c1"), "the second click did not close it");
    assert_eq!(h.script.connect_calls.borrow().len(), 1);

    h.clear_events();
    h.row_click("c2", Modifiers::none(), 1);
    h.row_click("c2", Modifiers::none(), 2);
    assert!(h.events().iter().all(|event| !matches!(event, SidebarEvent::OpenDatabaseBrowser { .. })));
}

/// `sidebarActivation = "double"`: a single click only selects; a double click toggles a
/// connection or opens a table.
#[gpui_kit::test]
fn double_activation_mode(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({ "sidebarActivation": "double" }), false, 320., 800.);
    h.set_connections(vec![sqlite("c1", "One")], None);
    h.row_click("c1", Modifiers::none(), 1);
    assert_eq!(h.selected().as_deref(), Some("c1"));
    assert!(h.script.connect_calls.borrow().is_empty());
    assert!(!h.expanded("c1"));
    h.row_click("c1", Modifiers::none(), 2);
    assert_eq!(*h.script.connect_calls.borrow(), ["c1"]);
    assert!(h.expanded("c1"));
    assert!(h.events().iter().all(|event| !matches!(event, SidebarEvent::OpenDatabaseBrowser { .. })));

    h.toggle("c1:db");
    h.toggle("c1:db:__tables");
    h.clear_events();
    h.row_click(T1, Modifiers::none(), 1);
    assert!(open_data_events(&h.events()).is_empty());
    assert_eq!(h.selected().as_deref(), Some(T1));
    h.row_click(T1, Modifiers::none(), 2);
    assert_eq!(open_data_events(&h.events()), [(T1.to_string(), false, false)]);
}

/// TI:1413-1423: the chevron selects the row and toggles it; the row's own action does not run.
#[gpui_kit::test]
fn chevron_click_toggles_without_row_action(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 320., 800.);
    h.open_standard();
    h.clear_events();
    h.click_with(&format!("sidebar-row-{T1}-expander"), Modifiers::none(), 1);
    assert!(h.expanded(T1));
    assert!(h.events().is_empty());
    assert_eq!(h.selected().as_deref(), Some(T1));
    h.click_with(&format!("sidebar-row-{T1}-expander"), Modifiers::none(), 1);
    assert!(!h.expanded(T1));
}

#[gpui_kit::test]
fn arrow_keys_move_expand_collapse(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 320., 800.);
    h.open_standard();
    h.select("c1:db", SelectModifiers::default());
    h.keys("down");
    assert_eq!(h.selected().as_deref(), Some("c1:db:__tables"));
    h.keys("down");
    assert_eq!(h.selected().as_deref(), Some(T1));
    h.keys("right");
    assert!(h.expanded(T1));
    assert_eq!(h.selected().as_deref(), Some(T1));
    h.keys("right");
    assert_eq!(h.selected().as_deref(), Some("c1:db:__tables:t1:id"));
    h.keys("left");
    assert_eq!(h.selected().as_deref(), Some(T1));
    h.keys("left");
    assert!(!h.expanded(T1));
    assert_eq!(h.selected().as_deref(), Some(T1));
    h.keys("up");
    assert_eq!(h.selected().as_deref(), Some("c1:db:__tables"));
    h.select("c1", SelectModifiers::default());
    h.keys("up");
    assert_eq!(h.selected().as_deref(), Some("c1"));
    assert_eq!(h.selection(), ["c1"]);
}

/// Enter is not handled by the tree (r3 §4.2).
#[gpui_kit::test]
fn enter_does_nothing(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 320., 800.);
    h.open_standard();
    h.select(T1, SelectModifiers::default());
    h.clear_events();
    h.script.load_calls.borrow_mut().clear();
    h.keys("enter");
    assert!(h.events().is_empty());
    assert!(h.script.load_calls.borrow().is_empty());
    assert_eq!(h.selected().as_deref(), Some(T1));
    assert!(!h.expanded(T1));
}

/// RH:1169-1173, 1329-1341: F5 and Mod+R reload the selected row, for the types that can refresh.
#[gpui_kit::test]
fn f5_refreshes_selected_node(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 320., 800.);
    h.open_standard();
    h.select("c1:db", SelectModifiers::default());
    h.script.load_calls.borrow_mut().clear();
    h.keys("f5");
    assert_eq!(h.script.load_calls.borrow().first().map(String::as_str), Some("c1:db"));
    let after_f5 = h.script.load_calls.borrow().len();
    h.keys("secondary-r");
    assert!(h.script.load_calls.borrow().len() > after_f5);
    // A closed table of a connected connection reloads in place (a forced reload).
    h.select(T2, SelectModifiers::default());
    h.script.load_calls.borrow_mut().clear();
    h.keys("f5");
    assert_eq!(*h.script.load_calls.borrow(), [T2]);
    assert!(!h.expanded(T2));
    // A column does not refresh.
    h.toggle(T1);
    h.script.load_calls.borrow_mut().clear();
    h.select("c1:db:__tables:t1:id", SelectModifiers::default());
    h.keys("f5");
    assert!(h.script.load_calls.borrow().is_empty());
}

/// RH:2300-2335 with `sidebarCopyTableNameSeparator`: the default `comma` joins with `,` (Vue's
/// `COLUMN_NAME_COPY_SEPARATOR_VALUES.comma` has no space; the brief's `"t1, t2"` is not what Vue copies).
#[gpui_kit::test]
fn mod_c_copies_selected_names(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 320., 800.);
    h.open_standard();
    h.select(T1, SelectModifiers::default());
    h.select(T2, toggle_mod());
    assert_eq!(h.selection(), [T1, T2]);
    h.keys("secondary-c");
    assert_eq!(h.clipboard().as_deref(), Some("t1,t2"));

    h.select(T2, SelectModifiers::default());
    h.keys("secondary-c");
    assert_eq!(h.clipboard().as_deref(), Some("t2"));

    h.select("c1", SelectModifiers::default());
    h.keys("secondary-c");
    assert_eq!(h.clipboard().as_deref(), Some("One"));

    let mut h = harness(cx, json!({ "sidebarCopyTableNameSeparator": "comma-newline" }), false, 320., 800.);
    h.open_standard();
    h.select(T1, SelectModifiers::default());
    h.select(T2, toggle_mod());
    h.keys("secondary-c");
    assert_eq!(h.clipboard().as_deref(), Some("t1,\nt2"));
}

/// Mod+E asks for the edit dialog of a single selected connection; a multi-selection does not.
#[gpui_kit::test]
fn mod_e_requests_edit_for_a_single_connection(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 320., 800.);
    h.set_connections(vec![sqlite("c1", "One"), sqlite("c2", "Two")], None);
    h.select("c1", SelectModifiers::default());
    h.keys("secondary-e");
    assert!(matches!(h.events().as_slice(), [SidebarEvent::EditConnection { connection_id }] if connection_id == "c1"));
    h.clear_events();
    h.select("c2", toggle_mod());
    h.keys("secondary-e");
    assert!(h.events().is_empty(), "two connections are selected");
}

#[gpui_kit::test]
fn delete_key_requests_connection_delete(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 320., 800.);
    h.set_connections(vec![sqlite("c1", "One"), sqlite("c2", "Two")], None);
    h.select("c1", SelectModifiers::default());
    h.keys("delete");
    assert!(matches!(
        h.events().as_slice(),
        [SidebarEvent::DeleteConnections { connection_ids }] if connection_ids == &["c1".to_string()]
    ));
    h.clear_events();
    h.select("c2", toggle_mod());
    h.keys("backspace");
    assert!(matches!(
        h.events().as_slice(),
        [SidebarEvent::DeleteConnections { connection_ids }] if connection_ids == &["c1".to_string(), "c2".to_string()]
    ));
    h.clear_events();
    h.keys("shift-delete");
    assert!(h.events().is_empty());
}

/// TI:1444-1453, 659-720: Shift extends a range from the anchor, Cmd toggles a row; database,
/// schema and folder rows cannot join.
#[gpui_kit::test]
fn shift_and_cmd_click_selection(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 320., 800.);
    h.open_standard();
    let cmd = with(|m| m.platform = true);
    let shift = with(|m| m.shift = true);
    h.row_click(T1, Modifiers::none(), 1);
    assert_eq!(h.selection(), [T1]);
    h.row_click(T2, cmd, 1);
    assert_eq!(h.selection(), [T1, T2]);
    assert_eq!(h.selected().as_deref(), Some(T2));
    assert!(!h.read(|tree| tree.multi_select_active()));
    h.row_click(T1, cmd, 1);
    assert_eq!(h.selection(), [T2]);
    h.row_click(T1, Modifiers::none(), 1);
    assert_eq!(h.selection(), [T1]);
    h.row_click(T2, shift, 1);
    assert_eq!(h.selection(), [T1, T2]);
    h.row_click(T1, Modifiers::none(), 1);
    // Database rows take no modifier selection: `selectTreeNodeRange` falls back to
    // `selectSingleTreeNode` (TI:680-684), so the click selects the database alone.
    h.row_click("c1:db", shift, 1);
    assert_eq!(h.selection(), ["c1:db"]);
    h.row_click("c1:db:__tables", cmd, 1);
    assert_eq!(h.selection(), ["c1:db:__tables"]);
}

/// CT:1515-1523: a click on the blank part of the tree clears the selection.
#[gpui_kit::test]
fn click_empty_area_clears_selection(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 320., 800.);
    h.open_standard();
    h.row_click(T1, Modifiers::none(), 1);
    assert_eq!(h.selected().as_deref(), Some(T1));
    let area = bounds(&mut h.cx, "sidebar-tree-area".to_string()).expect("tree area");
    h.cx.simulate_click(point(area.center().x, area.bottom() - px(10.)), Modifiers::none());
    h.cx.run_until_parked();
    assert_eq!(h.selected(), None);
    assert!(h.selection().is_empty());
}

/// CT:2351-2363: while the pointer is over the tree a printable key extends the query, Backspace
/// shortens it and Escape clears it. The search bar that shows it is Task 7's.
#[gpui_kit::test]
fn type_to_search_selects_match(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}), false, 320., 800.);
    h.open_standard();
    // The harness's pointer rests at the window origin, over the tree; this test starts with it outside.
    let tree = h.tree.clone();
    h.cx.update(|_, cx| tree.update(cx, |tree, _| tree.set_pointer_inside(false)));
    h.keys("t");
    assert_eq!(h.type_search(), "");
    let tree = h.tree.clone();
    h.cx.update(|_, cx| tree.update(cx, |tree, _| tree.set_pointer_inside(true)));
    h.keys("t 1");
    assert_eq!(h.type_search(), "t1");
    // After the 300 ms debounce the list is filtered by the typed text: t1 stays, t2 goes.
    h.cx.executor().advance_clock(std::time::Duration::from_millis(400));
    h.cx.run_until_parked();
    let shown: Vec<String> = h.read(|tree| tree.flat_rows().into_iter().map(|row| row.id).collect());
    assert!(shown.iter().any(|id| id == T1), "{shown:?}");
    assert!(!shown.iter().any(|id| id == T2), "{shown:?}");
    h.keys("backspace");
    assert_eq!(h.type_search(), "t");
    h.keys("secondary-t");
    assert_eq!(h.type_search(), "t");
    h.keys("escape");
    assert_eq!(h.type_search(), "");
}

/// `isCancelSearchShortcut(event)` is called without the settings (CT:2352): a rebound
/// `cancelSearch` does not change the key, Escape still clears.
#[gpui_kit::test]
fn type_search_cancels_on_escape_whatever_the_binding(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({ "shortcuts": { "cancelSearch": "Mod+K" } }), false, 320., 800.);
    h.open_standard();
    let tree = h.tree.clone();
    h.cx.update(|_, cx| tree.update(cx, |tree, _| tree.set_pointer_inside(true)));
    h.keys("t");
    assert_eq!(h.type_search(), "t");
    // The search row "t" opens re-lays the tree out under the harness's resting pointer and the
    // root's hover drops; the pointer is still over the tree (`pointerInsideTree`).
    h.cx.update(|_, cx| tree.update(cx, |tree, _| tree.set_pointer_inside(true)));
    h.keys("escape");
    assert_eq!(h.type_search(), "");
}

#[test]
fn multi_selection_transitions_follow_vue() {
    use super::selection::{multi_selection_after_toggle, supports_modifier_selection};
    let first = multi_selection_after_toggle(&["old".to_string()], false, "a");
    assert_eq!(first.connection_ids, ["a"]);
    assert!(first.active);
    let second = multi_selection_after_toggle(&first.connection_ids, true, "b");
    assert_eq!(second.connection_ids, ["a", "b"]);
    assert_eq!(second.active_connection_id.as_deref(), Some("b"));
    let third = multi_selection_after_toggle(&second.connection_ids, true, "b");
    assert_eq!(third.connection_ids, ["a"]);
    assert_eq!(third.active_connection_id.as_deref(), Some("a"));
    let last = multi_selection_after_toggle(&["a".to_string()], true, "a");
    assert!(last.connection_ids.is_empty());
    assert!(!last.active);
    assert_eq!(last.active_connection_id, None);
    assert_eq!(last.anchor_connection_id.as_deref(), Some("a"));
    assert!(supports_modifier_selection(&NodeType::Table));
    assert!(supports_modifier_selection(&NodeType::Connection));
    assert!(!supports_modifier_selection(&NodeType::Database));
    assert!(!supports_modifier_selection(&NodeType::Schema));
    assert!(!supports_modifier_selection(&NodeType::GroupTables));
}

// ------------------------------------------------------------------ the workspace wiring

mod workspace_wiring {
    use super::super::ConnectionCheckbox;
    use super::*;
    use crate::query::query_surface::tests::wait_until;
    use crate::services::{self, Services};
    use crate::workspace::{app_menu, tests::setup, Workspace, UNBUILT_ACTIONS};

    fn seed(services: &Services, configs: &[ConnectionConfig], layout: Option<Value>) {
        let rt = services::runtime().unwrap();
        rt.block_on(services.connections().save_all(configs)).unwrap();
        if let Some(layout) = layout {
            rt.block_on(services.connections().save_layout(&layout)).unwrap();
        }
    }

    fn fake_backend(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Rc<Script> {
        let script = Rc::new(Script::default());
        standard_tree(&script);
        let tree = cx.update(|_, cx| workspace.read(cx).sidebar_tree().clone());
        let backend = FakeBackend(script.clone());
        cx.update(|_, cx| tree.update(cx, |tree, _| tree.set_backend(Rc::new(backend))));
        script
    }

    #[gpui_kit::test]
    fn header_buttons_enabled(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let layout = json!({
            "groups": [{ "id": "g1", "name": "Group", "collapsed": false }],
            "order": [{ "type": "group", "id": "g1", "children": [{ "type": "connection", "id": "c1" }] }],
        });
        let (workspace, mut cx) = setup(cx, &dir, |services| seed(services, &[sqlite("c1", "One")], Some(layout)));
        for id in ["sidebar-collapse-all", "sidebar-new-group", "sidebar-refresh"] {
            assert!(!UNBUILT_ACTIONS.contains(&id), "{id} is built");
            assert!(cx.debug_bounds(id).is_some(), "{id} is rendered");
        }
        let tree = cx.update(|_, cx| workspace.read(cx).sidebar_tree().clone());
        wait_until(&mut cx, |cx| cx.update(|_, cx| tree.read(cx).node("g1").is_some()));
        assert!(cx.update(|_, cx| tree.read(cx).state().expanded.contains("g1")), "the group starts open");
        let at = cx.debug_bounds("sidebar-collapse-all").unwrap().center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| tree.read(cx).state().expanded.contains("g1")), "Collapse all closes it");
        // New Group (P2.3 Task 8) adds a group named "New Group" and starts renaming it.
        let at = cx.debug_bounds("sidebar-new-group").unwrap().center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
        let (renaming, label) = cx.update(|_, cx| {
            let tree = tree.read(cx);
            let id = tree.renaming_id().map(str::to_string);
            let label = id.as_deref().and_then(|id| tree.node(id)).map(|node| node.label.clone());
            (id, label)
        });
        assert!(renaming.is_some(), "the new group is in rename mode");
        assert_eq!(label.as_deref(), Some("New Group"));
    }

    #[gpui_kit::test]
    fn welcome_connected_count_follows_tree(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |services| seed(services, &[sqlite("c1", "One")], None));
        let _script = fake_backend(&workspace, &mut cx);
        let tree = cx.update(|_, cx| workspace.read(cx).sidebar_tree().clone());
        wait_until(&mut cx, |cx| cx.update(|_, cx| tree.read(cx).node("c1").is_some()));
        let connected =
            |cx: &mut VisualTestContext| cx.update(|_, cx| workspace.read(cx).welcome().read(cx).stats().connected);
        assert_eq!(connected(&mut cx), 0);
        cx.update(|_, cx| tree.update(cx, |tree, cx| tree.toggle("c1", cx)));
        cx.run_until_parked();
        assert_eq!(connected(&mut cx), 1);
        cx.update(|_, cx| tree.update(cx, |tree, cx| tree.disconnect("c1", cx)));
        cx.run_until_parked();
        assert_eq!(connected(&mut cx), 0);
    }

    #[gpui_kit::test]
    fn dock_reopen_refreshes_connections(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (_workspace, mut cx) = setup(cx, &dir, |_| {});
        let before = app_menu::REOPEN_REFRESHES.load(std::sync::atomic::Ordering::SeqCst);
        cx.update(|_, cx| app_menu::reopen(cx));
        cx.run_until_parked();
        let after = app_menu::REOPEN_REFRESHES.load(std::sync::atomic::Ordering::SeqCst);
        assert!(after > before, "reopen asks dbx-core to refresh the connections");
    }

    fn focus_tree(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
        let tree = cx.update(|_, cx| workspace.read(cx).sidebar_tree().clone());
        cx.update(|window, cx| {
            let focus = gpui_kit::Focusable::focus_handle(tree.read(cx), cx);
            window.focus(&focus, cx);
        });
    }

    #[gpui_kit::test]
    fn mod_e_opens_edit_dialog_for_connection(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |services| seed(services, &[sqlite("c1", "One")], None));
        let tree = cx.update(|_, cx| workspace.read(cx).sidebar_tree().clone());
        wait_until(&mut cx, |cx| cx.update(|_, cx| tree.read(cx).node("c1").is_some()));
        cx.update(|_, cx| tree.update(cx, |tree, cx| tree.select("c1", SelectModifiers::default(), cx)));
        focus_tree(&workspace, &mut cx);
        assert!(cx.update(|_, cx| workspace.read(cx).connection_dialog(cx)).is_none());
        cx.simulate_keystrokes("secondary-e");
        assert!(cx.update(|_, cx| workspace.read(cx).connection_dialog(cx)).is_some());
    }

    #[gpui_kit::test]
    fn delete_key_on_connection_requests_delete(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |services| seed(services, &[sqlite("c1", "One")], None));
        let tree = cx.update(|_, cx| workspace.read(cx).sidebar_tree().clone());
        wait_until(&mut cx, |cx| cx.update(|_, cx| tree.read(cx).node("c1").is_some()));
        cx.update(|_, cx| tree.update(cx, |tree, cx| tree.select("c1", SelectModifiers::default(), cx)));
        focus_tree(&workspace, &mut cx);
        cx.simulate_keystrokes("delete");
        let confirm = cx.update(|_, cx| workspace.read(cx).delete_confirm()).expect("delete confirm");
        cx.update(|_, cx| {
            assert_eq!(confirm.read(cx).ids(), ["c1".to_string()]);
            assert!(confirm.read(cx).message().contains("One"));
        });
    }

    /// AS:34-84, 203-269: the checkbox switches the header to the title with the count and the
    /// five controls in order; Exit (or Escape) brings the normal header back.
    #[gpui_kit::test]
    fn connection_checkbox_enters_multi_select_header(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) =
            setup(cx, &dir, |services| seed(services, &[sqlite("c1", "One"), sqlite("c2", "Two")], None));
        let tree = cx.update(|_, cx| workspace.read(cx).sidebar_tree().clone());
        wait_until(&mut cx, |cx| cx.update(|_, cx| tree.read(cx).node("c2").is_some()));
        assert!(cx.debug_bounds("sidebar-collapse-all").is_some());
        assert!(cx.debug_bounds("sidebar-multi-select-title").is_none());

        let at = cx.debug_bounds("sidebar-row-c1-checkbox").expect("checkbox").center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
        assert!(cx.update(|_, cx| tree.read(cx).multi_select_active()));
        assert_eq!(cx.update(|_, cx| tree.read(cx).selected_connection_ids()), ["c1"]);
        assert!(cx.debug_bounds("sidebar-multi-select-title").is_some());
        assert!(cx.debug_bounds("sidebar-multi-select-count").is_some());
        assert!(cx.debug_bounds("sidebar-collapse-all").is_none());
        let lefts: Vec<_> = [
            "sidebar-multi-new-group",
            "sidebar-multi-move-to-group",
            "sidebar-multi-delete",
            "sidebar-multi-select-all",
            "sidebar-multi-exit",
        ]
        .iter()
        .map(|id| cx.debug_bounds(id).unwrap_or_else(|| panic!("{id} is drawn")).left())
        .collect();
        assert!(lefts.windows(2).all(|pair| pair[0] < pair[1]), "AS order: {lefts:?}");

        // Select all, then the same button deselects everything and leaves multi-select.
        let at = cx.debug_bounds("sidebar-multi-select-all").unwrap().center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
        assert!(cx.update(|_, cx| tree.read(cx).all_connections_selected()));
        let at = cx.debug_bounds("sidebar-multi-select-all").unwrap().center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| tree.read(cx).multi_select_active()));
        assert!(cx.debug_bounds("sidebar-collapse-all").is_some());

        // Exit button.
        let at = cx.debug_bounds("sidebar-row-c2-checkbox").unwrap().center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
        let at = cx.debug_bounds("sidebar-multi-exit").unwrap().center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("sidebar-multi-select-title").is_none());
        assert!(cx.update(|_, cx| tree.read(cx).selected_ids().is_empty()));

        // Escape leaves it too.
        let at = cx.debug_bounds("sidebar-row-c2-checkbox").unwrap().center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
        focus_tree(&workspace, &mut cx);
        cx.simulate_keystrokes("escape");
        assert!(cx.debug_bounds("sidebar-multi-select-title").is_none());
    }

    /// The group checkbox ticks every connection under it (TI:770-802).
    #[gpui_kit::test]
    fn group_checkbox_is_tri_state(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let layout = json!({
            "groups": [{ "id": "g1", "name": "Group", "collapsed": false }],
            "order": [{ "type": "group", "id": "g1", "children": [
                { "type": "connection", "id": "c1" }, { "type": "connection", "id": "c2" }] }],
        });
        let (workspace, mut cx) =
            setup(cx, &dir, |services| seed(services, &[sqlite("c1", "One"), sqlite("c2", "Two")], Some(layout)));
        let tree = cx.update(|_, cx| workspace.read(cx).sidebar_tree().clone());
        wait_until(&mut cx, |cx| cx.update(|_, cx| tree.read(cx).node("g1").is_some()));
        let state = |cx: &mut VisualTestContext| cx.update(|_, cx| tree.read(cx).group_checkbox("g1"));
        assert_eq!(state(&mut cx), ConnectionCheckbox::None);
        let at = cx.debug_bounds("sidebar-row-g1-checkbox").expect("group checkbox").center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(state(&mut cx), ConnectionCheckbox::All);
        assert_eq!(cx.update(|_, cx| tree.read(cx).selected_connection_ids()), ["c1", "c2"]);
        let at = cx.debug_bounds("sidebar-row-c1-checkbox").unwrap().center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(state(&mut cx), ConnectionCheckbox::Partial);
    }

    /// `App.vue:2386-2430`: the quick-start row remembers the connection, makes it active, opens a
    /// query tab on it (P2.4) and connects without opening the tree row.
    #[gpui_kit::test]
    fn quick_start_row_connects_and_opens_a_query_tab(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) =
            setup(cx, &dir, |services| seed(services, &[sqlite("c1", "One"), sqlite("c2", "Two")], None));
        let script = fake_backend(&workspace, &mut cx);
        let tree = cx.update(|_, cx| workspace.read(cx).sidebar_tree().clone());
        wait_until(&mut cx, |cx| cx.update(|_, cx| tree.read(cx).node("c2").is_some()));
        let at = cx.debug_bounds("welcome-recent-c2").expect("quick-start row").center();
        cx.simulate_click(at, Modifiers::none());
        wait_until(&mut cx, |cx| cx.update(|_, cx| tree.read(cx).connected_ids().contains("c2")));

        let targets: Vec<(String, String)> = cx.update(|_, cx| {
            workspace
                .read(cx)
                .query_surfaces(cx)
                .iter()
                .map(|surface| {
                    let target = surface.read(cx).target().clone();
                    (target.connection_id, target.database)
                })
                .collect()
        });
        assert_eq!(targets, [("c2".to_string(), "main".to_string())]);
        assert_eq!(*script.connect_calls.borrow(), ["c2"]);
        assert!(!cx.update(|_, cx| tree.read(cx).state().expanded.contains("c2")), "the row stays closed");
        assert_eq!(cx.update(|_, cx| tree.read(cx).active_connection().map(str::to_string)).as_deref(), Some("c2"));
        let recent: Vec<String> = cx.update(|_, cx| {
            workspace.read(cx).welcome().read(cx).recent_connections().iter().map(|c| c.id.clone()).collect()
        });
        assert_eq!(recent, ["c2", "c1"]);
        let stored = cx.update(|_, cx| {
            cx.global::<crate::settings::SettingsStore>()
                .raw(crate::workspace::welcome::RECENT_CONNECTION_IDS_KEY)
                .cloned()
        });
        let stored = stored.expect("recent ids stored");
        assert_eq!(crate::workspace::welcome::parse_recent_connection_ids(Some(&stored)), ["c2"]);
    }
}
