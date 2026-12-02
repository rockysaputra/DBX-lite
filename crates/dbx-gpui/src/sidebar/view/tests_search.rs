//! The search row, the list options, the connected-only filter and Locate (P2.3 Task 7).
//!
//! The tree is drawn over a scripted [`SidebarBackend`] that counts loads, and (for the remote
//! search and locate flows) over a real SQLite connection through [`ServicesBackend`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dbx_core::models::connection::ConnectionConfig;
use futures::future::BoxFuture;
use gpui_kit::{
    px, size, AppContext as _, BackgroundExecutor, Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext,
};
use serde_json::{json, Value};

use super::backend::ServicesBackend;
use super::search_row::{
    HighlightPhase, ROW_BUTTON_SIZE, SEARCH_INPUT_HEIGHT, SEARCH_PAD_LEFT, SEARCH_PAD_RIGHT, SEARCH_TEXT_SIZE,
};
use super::{SidebarBackend, SidebarTree};
use crate::app_paths::AppPaths;
use crate::i18n::{I18n, Locale};
use crate::secrets::{MemorySecretStore, SecretStore};
use crate::services;
use crate::settings::editor::{EditorSettingsView, Platform};
use crate::sidebar::node::{NodeType, TreeNode};
use crate::sidebar::search::{LocateTarget, SearchScope};
use crate::theme::DbxTheme;

// ------------------------------------------------------------------ the scripted backend

#[derive(Default)]
struct Script {
    /// The rows each node id loads.
    loads: RefCell<HashMap<String, Vec<TreeNode>>>,
    /// The rows a folder loads when the search filter applies (else `loads`).
    filtered: RefCell<HashMap<String, Vec<TreeNode>>>,
    load_calls: RefCell<Vec<String>>,
    /// `(folder id, filter)`.
    filtered_calls: RefCell<Vec<(String, String)>>,
    disconnects: RefCell<Vec<String>>,
}

struct FakeBackend(Rc<Script>);

impl SidebarBackend for FakeBackend {
    fn connect(&self, config: ConnectionConfig) -> BoxFuture<'static, Result<String, String>> {
        Box::pin(async move { Ok(config.id) })
    }

    fn disconnect(&self, connection_id: String) -> BoxFuture<'static, Result<(), String>> {
        self.0.disconnects.borrow_mut().push(connection_id);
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

    fn load_filtered(
        &self,
        _: ConnectionConfig,
        node: TreeNode,
        filter: String,
    ) -> BoxFuture<'static, Result<Option<Vec<TreeNode>>, String>> {
        self.0.filtered_calls.borrow_mut().push((node.id.clone(), filter));
        let rows = {
            let (filtered, loads) = (self.0.filtered.borrow(), self.0.loads.borrow());
            filtered.get(&node.id).or_else(|| loads.get(&node.id)).cloned()
        };
        Box::pin(async move { Ok(rows) })
    }
}

fn sqlite(id: &str, name: &str) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": id, "name": name, "db_type": "sqlite", "host": "/tmp/x.sqlite", "port": 0, "username": "", "password": "",
    }))
    .expect("sqlite config")
}

fn node(id: &str, label: &str, node_type: NodeType) -> TreeNode {
    let mut node = TreeNode::new(id, label, node_type);
    node.connection_id = Some("c1".into());
    node.database = Some("db".into());
    node
}

fn table(name: &str) -> TreeNode {
    let mut table = node(&format!("c1:db:__tables:{name}"), name, NodeType::Table);
    table.table_name = Some(name.into());
    table
}

/// `c1` → `db` → `Tables` (`t1`, `t2`, `t3`) and `Views` (`v1`).
fn standard(script: &Script, tables: Vec<TreeNode>) {
    let database = node("c1:db", "db", NodeType::Database);
    script.loads.borrow_mut().insert("c1".into(), vec![database]);
    let folders = vec![
        node("c1:db:__tables", "tree.tables", NodeType::GroupTables),
        node("c1:db:__views", "tree.views", NodeType::GroupViews),
    ];
    script.loads.borrow_mut().insert("c1:db".into(), folders);
    script.loads.borrow_mut().insert("c1:db:__tables".into(), tables);
    script.loads.borrow_mut().insert("c1:db:__views".into(), vec![node("c1:db:__views:v1", "v1", NodeType::View)]);
}

struct Rig {
    tree: Entity<SidebarTree>,
    script: Rc<Script>,
    cx: VisualTestContext,
    executor: BackgroundExecutor,
}

fn rig(cx: &mut TestAppContext, settings: Value, configs: Vec<ConnectionConfig>) -> Rig {
    let script = Rc::new(Script::default());
    standard(&script, ["t1", "t2", "t3"].map(table).to_vec());
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(I18n::new(Locale::En));
        cx.set_global(EditorSettingsView::from_stored(Some(&settings), Platform::current()));
        cx.set_global(DbxTheme::light());
    });
    let executor = cx.executor();
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let backend = FakeBackend(script.clone());
    let window = cx.add_window(move |window, cx| {
        let tree = cx.new(|cx| SidebarTree::with_backend(Rc::new(backend), window, cx));
        *out.borrow_mut() = Some(tree.clone());
        gpui_kit::component::Root::new(tree, window, cx)
    });
    let tree = slot.borrow_mut().take().expect("tree");
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(320.), px(800.)));
    let mut rig = Rig { tree, script, cx, executor };
    rig.update(|tree, cx| tree.set_connections(configs, None, Vec::new(), cx));
    rig
}

impl Rig {
    fn update<R>(&mut self, run: impl FnOnce(&mut SidebarTree, &mut gpui_kit::Context<SidebarTree>) -> R) -> R {
        let tree = self.tree.clone();
        let result = self.cx.update(|_, cx| tree.update(cx, run));
        self.cx.run_until_parked();
        result
    }

    fn read<R>(&mut self, read: impl FnOnce(&SidebarTree) -> R) -> R {
        let tree = self.tree.clone();
        self.cx.update(|_, cx| read(tree.read(cx)))
    }

    fn toggle(&mut self, id: &str) {
        self.update(|tree, cx| tree.toggle(id, cx));
    }

    /// Connects `c1` and opens `db` and `Tables`.
    fn open_tables(&mut self) {
        for id in ["c1", "c1:db", "c1:db:__tables"] {
            self.toggle(id);
        }
    }

    fn type_query(&mut self, text: &str) {
        let tree = self.tree.clone();
        let text = text.to_string();
        self.cx.update(|window, cx| tree.update(cx, |tree, cx| tree.set_query(&text, window, cx)));
        self.cx.run_until_parked();
    }

    fn advance(&mut self, millis: u64) {
        self.executor.advance_clock(Duration::from_millis(millis));
        self.cx.run_until_parked();
    }

    fn rows(&mut self) -> Vec<String> {
        self.read(|tree| tree.flat_rows().into_iter().map(|row| row.id).collect())
    }

    fn bounds(&mut self, selector: &str) -> Option<Bounds<Pixels>> {
        let selector: &'static str = Box::leak(selector.to_string().into_boxed_str());
        self.cx.debug_bounds(selector)
    }

    fn local_search(&mut self) -> bool {
        let tree = self.tree.clone();
        self.cx.update(|_, cx| tree.read(cx).local_search(cx))
    }

    fn custom_options(&mut self) -> bool {
        let tree = self.tree.clone();
        self.cx.update(|_, cx| tree.read(cx).has_custom_list_options(cx))
    }

    fn click(&mut self, selector: &str) {
        let at = self.bounds(selector).unwrap_or_else(|| panic!("{selector} is not painted")).center();
        self.cx.simulate_click(at, Modifiers::none());
        self.cx.run_until_parked();
    }
}

fn near(actual: Pixels, expected: f32, what: &str) {
    assert!((f32::from(actual) - expected).abs() < 0.6, "{what}: {} vs {expected}", f32::from(actual));
}

// ------------------------------------------------------------------ the row

/// CT:2524-2582: a 24 px input with 28 px left and 76 px right padding at 12 px text, the leading
/// icon 8 px in, the three controls on its right, and 24 x 24 buttons after it.
#[gpui_kit::test]
fn search_row_layout(cx: &mut TestAppContext) {
    assert_eq!(
        (SEARCH_INPUT_HEIGHT, SEARCH_PAD_LEFT, SEARCH_PAD_RIGHT, SEARCH_TEXT_SIZE, ROW_BUTTON_SIZE),
        (24., 28., 76., 12., 24.)
    );
    let mut rig = rig(cx, json!({}), vec![sqlite("c1", "One")]);
    let input = rig.bounds("sidebar-search-input").expect("input");
    near(input.size.height, 24., "input height");
    let icon = rig.bounds("sidebar-search-icon").expect("icon");
    near(icon.origin.x - input.origin.x, 8., "icon offset");
    // Without text there is no clear button; the toggle and the switch sit at the right edge.
    assert!(rig.bounds("sidebar-search-clear").is_none());
    let local = rig.bounds("sidebar-search-local").expect("local switch");
    near(local.size.width, 24., "switch width");
    near(local.size.height, 14., "switch height");
    near(input.right() - local.right(), 2., "switch right inset");
    let regex = rig.bounds("sidebar-search-regex").expect("regex toggle");
    near(regex.size.height, 20., "toggle height");
    assert!(f32::from(regex.size.width) >= 20.);
    near(local.left() - regex.right(), 0., "toggle sits next to the switch");
    for selector in ["sidebar-locate", "sidebar-list-options", "sidebar-active-filter"] {
        let button = rig.bounds(selector).unwrap_or_else(|| panic!("{selector}"));
        near(button.size.width, 24., selector);
        near(button.size.height, 24., selector);
    }
    // Typing shows the clear button, left of the toggle.
    rig.type_query("ord");
    let clear = rig.bounds("sidebar-search-clear").expect("clear");
    near(clear.size.width, 20., "clear width");
    near(rig.bounds("sidebar-search-regex").unwrap().left() - clear.right(), 0., "clear sits next to the toggle");
}

/// CT:203-219: typing within 300 ms filters once.
#[gpui_kit::test]
fn debounce_300ms(cx: &mut TestAppContext) {
    let mut rig = rig(cx, json!({}), vec![sqlite("c1", "One")]);
    for (text, wait) in [("t", 100), ("t2", 100), ("t2x", 100)] {
        rig.type_query(text);
        rig.advance(wait);
        assert_eq!(rig.read(|tree| tree.search_runs()), 0, "no filter before the typing stops");
    }
    rig.advance(190);
    assert_eq!(rig.read(|tree| tree.search_runs()), 0, "300 ms are counted from the last key");
    rig.advance(20);
    assert_eq!(rig.read(|tree| (tree.search_runs(), tree.search_query().to_string())), (1, "t2x".to_string()));
    // The query is lower-cased unless Regex mode is on.
    rig.type_query("  T2X ");
    rig.advance(300);
    assert_eq!(rig.read(|tree| tree.search_query().to_string()), "t2x");
    // An empty box applies at once.
    rig.type_query("");
    assert_eq!(rig.read(|tree| tree.search_query().to_string()), "");
}

/// CT:2301-2305 and 454-462: Escape empties the box, and the folders search opened on its own
/// close again and drop their filtered rows.
#[gpui_kit::test]
fn escape_clears_and_collapses_auto_expanded(cx: &mut TestAppContext) {
    let mut rig = rig(cx, json!({}), vec![sqlite("c1", "One")]);
    rig.script.filtered.borrow_mut().insert("c1:db:__tables".into(), vec![table("t2")]);
    rig.script.filtered.borrow_mut().insert("c1:db:__views".into(), Vec::new());
    rig.toggle("c1");
    rig.toggle("c1:db");
    assert!(!rig.read(|tree| tree.state().expanded.contains("c1:db:__tables")), "the folder starts closed");

    rig.type_query("t2");
    rig.advance(300);
    assert_eq!(
        *rig.script.filtered_calls.borrow(),
        [("c1:db:__tables".to_string(), "t2".to_string()), ("c1:db:__views".to_string(), "t2".to_string())]
    );
    assert!(rig.read(|tree| tree.state().expanded.contains("c1:db:__tables")), "search opened the folder");
    assert_eq!(rig.rows(), ["c1", "c1:db", "c1:db:__tables", "c1:db:__tables:t2"]);
    assert_eq!(rig.read(|tree| tree.search_tracked()), ["c1:db:__tables", "c1:db:__views"]);

    // Escape in the box.
    let tree = rig.tree.clone();
    rig.cx.update(|window, cx| tree.update(cx, |tree, cx| tree.focus_search(window, cx)));
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert_eq!(rig.read(|tree| tree.search_text().to_string()), "");
    assert_eq!(rig.read(|tree| tree.search_query().to_string()), "");
    let (expanded, loaded, children) = rig.read(|tree| {
        (
            tree.state().expanded.contains("c1:db:__tables"),
            tree.state().loaded.contains("c1:db:__tables"),
            tree.node("c1:db:__tables").and_then(|folder| folder.children.clone()),
        )
    });
    assert!(!expanded && !loaded, "the folder closed again");
    assert_eq!(children, Some(Vec::new()), "its filtered rows are gone");
    assert!(rig.read(|tree| tree.search_tracked().is_empty()));
    assert_eq!(rig.rows(), ["c1", "c1:db", "c1:db:__tables", "c1:db:__views"]);
}

/// CT:2536-2537, 2549: an invalid expression turns the border destructive and the toggle red; the
/// local switch is disabled in Regex mode.
#[gpui_kit::test]
fn regex_invalid_shows_destructive_border_and_disables_local(cx: &mut TestAppContext) {
    let mut rig = rig(cx, json!({}), vec![sqlite("c1", "One")]);
    rig.type_query("[");
    assert!(!rig.read(|tree| tree.regex_invalid()), "ordinary mode never reports an invalid expression");
    rig.click("sidebar-search-regex");
    assert!(rig.read(|tree| tree.regex_mode() && tree.regex_invalid()));
    // The Regex mode query is not lower-cased, and an invalid expression matches nothing.
    assert_eq!(rig.read(|tree| tree.search_query().to_string()), "[");
    assert_eq!(rig.rows(), Vec::<String>::new());
    // The switch does nothing while Regex mode is on.
    rig.click("sidebar-search-local");
    assert!(!rig.local_search());
    rig.type_query("^o");
    assert!(!rig.read(|tree| tree.regex_invalid()));
    // Back to ordinary mode: the switch works again.
    rig.click("sidebar-search-regex");
    rig.click("sidebar-search-local");
    assert!(rig.local_search());
}

/// Local search filters what is loaded and never asks the backend (`sidebarGlobalSearchLocal`).
#[gpui_kit::test]
fn local_search_does_no_backend_calls(cx: &mut TestAppContext) {
    let mut rig = rig(cx, json!({ "sidebarGlobalSearchLocal": true }), vec![sqlite("c1", "One")]);
    rig.open_tables();
    let before = rig.script.load_calls.borrow().len();
    rig.type_query("t2");
    rig.advance(300);
    assert_eq!(rig.script.load_calls.borrow().len(), before, "no load");
    assert!(rig.script.filtered_calls.borrow().is_empty(), "no filtered load");
    assert_eq!(rig.rows(), ["c1", "c1:db", "c1:db:__tables", "c1:db:__tables:t2"]);
    // Regex mode is a projection too.
    rig.click("sidebar-search-regex");
    rig.type_query("^t[13]$");
    rig.advance(300);
    assert!(rig.script.filtered_calls.borrow().is_empty());
    assert_eq!(rig.rows(), ["c1", "c1:db", "c1:db:__tables", "c1:db:__tables:t1", "c1:db:__tables:t3"]);
}

/// "Filter by type": tables only keeps them and their ancestors; clearing the filter brings the rest back.
#[gpui_kit::test]
fn scope_filter_tables_only(cx: &mut TestAppContext) {
    let mut rig = rig(cx, json!({ "sidebarGlobalSearchLocal": true }), vec![sqlite("c1", "One")]);
    rig.open_tables();
    rig.toggle("c1:db:__views");
    assert!(rig.rows().contains(&"c1:db:__views:v1".to_string()));
    rig.update(|tree, cx| tree.list_option_selected("scope:table", cx));
    assert_eq!(rig.read(|tree| tree.search_scopes().to_vec()), [SearchScope::Table]);
    let rows = rig.rows();
    assert!(rows.contains(&"c1:db:__tables:t1".to_string()) && rows.contains(&"c1:db".to_string()));
    assert!(!rows.contains(&"c1:db:__views:v1".to_string()), "views are out of scope: {rows:?}");
    // The trigger shows the filtered icon with its dot; the menu offers "Clear filter".
    assert!(rig.custom_options());
    rig.update(|tree, cx| tree.list_option_selected("clear-scopes", cx));
    assert!(rig.rows().contains(&"c1:db:__views:v1".to_string()));
    assert!(!rig.custom_options());
}

/// The menu: sort entries, type entries, "Clear filter" only while a scope is on; picking stays open.
#[gpui_kit::test]
fn list_options_menu_lists_sort_and_type_entries(cx: &mut TestAppContext) {
    let mut rig = rig(cx, json!({}), vec![sqlite("c1", "One")]);
    rig.click("sidebar-list-options");
    for value in [
        "sort:manual",
        "sort:asc",
        "sort:desc",
        "scope:connection",
        "scope:database",
        "scope:schema",
        "scope:table",
        "scope:view",
    ] {
        assert!(rig.bounds(&format!("sidebar-option-{value}")).is_some(), "{value}");
    }
    assert!(rig.bounds("sidebar-option-clear-scopes").is_none());
    rig.click("sidebar-option-scope:view");
    assert!(rig.bounds("sidebar-option-clear-scopes").is_some(), "Clear filter appears with a scope");
    assert!(rig.bounds("sidebar-list-options-menu").is_some(), "the menu stays open");
    rig.click("sidebar-option-scope:view");
    assert!(rig.bounds("sidebar-option-clear-scopes").is_none());
}

/// `sidebarConnectionSortMode` is applied to the roots and saved with the editor settings.
#[gpui_kit::test]
fn sort_name_desc_persists(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let secrets: Arc<Mutex<dyn SecretStore>> = Arc::new(Mutex::new(MemorySecretStore::default()));
    let services = services::open_with_secrets(AppPaths::at(dir.path().join("data")), secrets).expect("services");
    let mut rig = rig(cx, json!({}), vec![sqlite("c1", "Alpha"), sqlite("c2", "Beta")]);
    let installed = services.clone();
    rig.cx.update(|_, cx| cx.set_global(installed));
    assert_eq!(rig.rows(), ["c1", "c2"]);
    rig.update(|tree, cx| tree.list_option_selected("sort:desc", cx));
    assert_eq!(rig.rows(), ["c2", "c1"]);
    assert!(rig.custom_options());
    let runtime = services::runtime().expect("runtime");
    // The save runs on the dbx-core runtime, which `run_until_parked` cannot see.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let saved = EditorSettingsView::load(&services.storage, runtime);
        if saved.get("sidebarConnectionSortMode") == Some(&json!("desc")) {
            break;
        }
        assert!(Instant::now() < deadline, "the sort mode was not saved: {:?}", saved.get("sidebarConnectionSortMode"));
        std::thread::sleep(Duration::from_millis(20));
    }
    rig.update(|tree, cx| tree.list_option_selected("sort:manual", cx));
    assert_eq!(rig.rows(), ["c1", "c2"]);
}

/// ActiveConnectionFilterButton: hollow 12 px circle with nothing connected, a solid 6 px dot with
/// something connected; pressed it lists connected connections only and shows the footer button,
/// which disconnects them all and resets the filter.
#[gpui_kit::test]
fn active_filter_dot_states_and_disconnect_all(cx: &mut TestAppContext) {
    let mut rig = rig(cx, json!({}), vec![sqlite("c1", "One"), sqlite("c2", "Two")]);
    near(rig.bounds("sidebar-active-filter-dot").expect("dot").size.width, 12., "hollow circle");
    rig.toggle("c1");
    near(rig.bounds("sidebar-active-filter-dot").expect("dot").size.width, 6., "solid dot");
    assert!(rig.bounds("sidebar-disconnect-all").is_none());

    rig.click("sidebar-active-filter");
    assert!(rig.read(|tree| tree.show_connected_only()));
    assert_eq!(rig.rows().iter().filter(|id| id.matches(':').count() == 0).cloned().collect::<Vec<_>>(), ["c1"]);
    assert!(rig.bounds("sidebar-disconnect-all").is_some(), "the footer button shows");

    rig.click("sidebar-disconnect-all");
    assert_eq!(*rig.script.disconnects.borrow(), ["c1"]);
    assert!(!rig.read(|tree| tree.show_connected_only()), "the filter resets once nothing is connected");
    assert_eq!(rig.rows(), ["c1", "c2"]);
    assert!(rig.bounds("sidebar-disconnect-all").is_none());
    near(rig.bounds("sidebar-active-filter-dot").expect("dot").size.width, 12., "hollow again");
}

/// RH:637: while a search is on, collapsing a big subtree keeps it loaded; without one it is released.
#[gpui_kit::test]
fn collapse_keeps_a_large_subtree_while_searching(cx: &mut TestAppContext) {
    let mut rig = rig(cx, json!({ "sidebarGlobalSearchLocal": true }), vec![sqlite("c1", "One")]);
    standard(&rig.script, (0..450).map(|n| table(&format!("t{n}"))).collect());
    rig.open_tables();
    rig.type_query("t1");
    rig.advance(300);
    rig.toggle("c1:db");
    assert!(!rig.read(|tree| tree.state().expanded.contains("c1:db")));
    assert_eq!(
        rig.read(|tree| tree.node("c1:db:__tables").and_then(|folder| folder.children.as_ref().map(Vec::len))),
        Some(450)
    );
    assert!(rig.read(|tree| tree.state().loaded.contains("c1:db:__tables")));
    // Without a query the same collapse releases the subtree.
    rig.type_query("");
    rig.toggle("c1:db");
    assert!(rig.read(|tree| tree.state().expanded.contains("c1:db")));
    rig.toggle("c1:db");
    assert_eq!(rig.read(|tree| tree.node("c1:db").and_then(|database| database.children.clone())), Some(Vec::new()));
}

// ------------------------------------------------------------------ locate

/// CT:1564-1671 over the scripted backend: from a closed tree the run connects, loads down to the
/// table, opens the ancestors, selects and shows the row, and flashes it for 1.8 s, then fades it for 0.28 s.
#[gpui_kit::test]
fn locate_loads_path_and_highlights(cx: &mut TestAppContext) {
    let mut rig = rig(cx, json!({}), vec![sqlite("c1", "One")]);
    let target = LocateTarget {
        connection_id: "c1".into(),
        database: Some("db".into()),
        schema: None,
        table: Some("t2".into()),
        saved_sql_id: None,
    };
    rig.update(|tree, cx| tree.locate(target, cx));
    let t2 = "c1:db:__tables:t2";
    assert_eq!(rig.read(|tree| tree.state().selected.clone()), Some(t2.to_string()));
    assert_eq!(rig.read(|tree| tree.state().selection.clone()), [t2]);
    assert!(rig.rows().contains(&t2.to_string()));
    assert!(rig.bounds(&format!("sidebar-row-{t2}")).is_some(), "the row is on screen");
    assert_eq!(rig.read(|tree| tree.highlight_phase(t2)), HighlightPhase::Holding);
    rig.advance(1800);
    assert_eq!(rig.read(|tree| tree.highlight_phase(t2)), HighlightPhase::Fading);
    rig.advance(280);
    assert_eq!(rig.read(|tree| tree.highlight_phase(t2)), HighlightPhase::Off);
}

/// Locate clears an active search first so the row is visible (CT:1605-1611).
#[gpui_kit::test]
fn locate_clears_the_filters(cx: &mut TestAppContext) {
    let mut rig = rig(cx, json!({ "sidebarGlobalSearchLocal": true }), vec![sqlite("c1", "One")]);
    rig.open_tables();
    rig.type_query("t3");
    rig.advance(300);
    rig.update(|tree, cx| tree.list_option_selected("scope:table", cx));
    let target = LocateTarget {
        connection_id: "c1".into(),
        database: Some("db".into()),
        schema: None,
        table: Some("t1".into()),
        saved_sql_id: None,
    };
    rig.update(|tree, cx| tree.locate(target, cx));
    assert_eq!(
        rig.read(|tree| (tree.search_text().to_string(), tree.search_query().to_string(), tree.search_scopes().len())),
        (String::new(), String::new(), 0)
    );
    assert!(rig.rows().contains(&"c1:db:__tables:t1".to_string()));
    assert_eq!(rig.read(|tree| tree.state().selected.clone()), Some("c1:db:__tables:t1".to_string()));
}

/// The button with no target does nothing (`if (!tab) return`); with one it runs the locate.
#[gpui_kit::test]
fn locate_button_needs_a_target(cx: &mut TestAppContext) {
    let mut rig = rig(cx, json!({}), vec![sqlite("c1", "One")]);
    rig.click("sidebar-locate");
    assert!(rig.script.load_calls.borrow().is_empty());
    rig.update(|tree, cx| {
        tree.set_locate_target(Some(LocateTarget {
            connection_id: "c1".into(),
            database: Some("db".into()),
            schema: None,
            table: None,
            saved_sql_id: None,
        }));
        tree.locate_active_tab(cx)
    });
    assert!(rig.read(|tree| tree.state().selected.as_deref() == Some("c1:db")));
}

// ------------------------------------------------------------------ SQLite

/// Waits for work on the dbx-core runtime, which `run_until_parked` cannot see.
fn wait_until(rig: &mut Rig, what: &str, mut done: impl FnMut(&mut Rig) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        rig.cx.run_until_parked();
        if done(rig) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// A SQLite connection with `t1`, `t2` and `t3` behind the real loader.
fn sqlite_rig(cx: &mut TestAppContext) -> (Rig, tempfile::TempDir) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().expect("temp dir");
    let secrets: Arc<Mutex<dyn SecretStore>> = Arc::new(Mutex::new(MemorySecretStore::default()));
    let services = services::open_with_secrets(AppPaths::at(dir.path().join("data")), secrets).expect("services");
    let database = dir.path().join("shop.db");
    rusqlite::Connection::open(&database)
        .unwrap()
        .execute_batch("CREATE TABLE t1 (id INTEGER); CREATE TABLE t2 (id INTEGER); CREATE TABLE t3 (id INTEGER);")
        .unwrap();
    let config: ConnectionConfig = serde_json::from_value(json!({
        "id": "c1", "name": "Shop", "db_type": "sqlite", "host": database.to_string_lossy(), "port": 0, "username": "", "password": "",
    }))
    .unwrap();
    let mut rig = rig(cx, json!({}), vec![]);
    let backend = Rc::new(ServicesBackend::new(services, None));
    rig.update(|tree, cx| {
        tree.set_backend(backend);
        tree.set_connections(vec![config], None, Vec::new(), cx);
    });
    (rig, dir)
}

fn labels(rig: &mut Rig, folder: &str) -> Vec<String> {
    rig.read(|tree| {
        tree.node(folder)
            .and_then(|folder| folder.children.as_ref())
            .map(|rows| rows.iter().map(|row| row.label.clone()).collect())
            .unwrap_or_default()
    })
}

/// CT:288-339 against SQLite: the folder reloads with the query as `filter`, so only `t2` is left,
/// its ancestors are open, and clearing the query brings every table back.
#[gpui_kit::test]
fn remote_search_loads_with_filter_and_expands_ancestors(cx: &mut TestAppContext) {
    let (mut rig, _dir) = sqlite_rig(cx);
    rig.toggle("c1");
    wait_until(&mut rig, "the database row", |rig| rig.read(|tree| tree.node("c1:main").is_some()));
    rig.toggle("c1:main");
    wait_until(&mut rig, "the folders", |rig| rig.read(|tree| tree.node("c1:main:__tables").is_some()));
    rig.toggle("c1:main:__tables");
    wait_until(&mut rig, "the tables", |rig| labels(rig, "c1:main:__tables").len() == 3);

    rig.type_query("t2");
    rig.advance(300);
    wait_until(&mut rig, "the filtered tables", |rig| labels(rig, "c1:main:__tables") == ["t2"]);
    assert!(rig.read(|tree| tree.state().expanded.contains("c1:main:__tables")));
    let rows = rig.rows();
    assert_eq!(&rows[..3], ["c1", "c1:main", "c1:main:__tables"]);
    assert_eq!(rows.len(), 4, "t2 under its folder: {rows:?}");

    rig.type_query("");
    wait_until(&mut rig, "every table again", |rig| labels(rig, "c1:main:__tables").len() == 3);
}

/// Locate against SQLite from a closed tree.
#[gpui_kit::test]
fn locate_finds_a_table_in_a_real_database(cx: &mut TestAppContext) {
    let (mut rig, _dir) = sqlite_rig(cx);
    let target = LocateTarget {
        connection_id: "c1".into(),
        database: Some("main".into()),
        schema: None,
        table: Some("t2".into()),
        saved_sql_id: None,
    };
    rig.update(|tree, cx| tree.locate(target, cx));
    wait_until(&mut rig, "the selection", |rig| {
        rig.read(|tree| {
            tree.state().selected.as_deref().and_then(|id| tree.node(id)).is_some_and(|row| row.label == "t2")
        })
    });
    let selected = rig.read(|tree| tree.state().selected.clone()).unwrap();
    assert!(rig.rows().contains(&selected));
    for ancestor in ["c1", "c1:main", "c1:main:__tables"] {
        assert!(rig.read(|tree| tree.state().expanded.contains(ancestor)), "{ancestor} is open");
    }
}

/// Vue reads `node.isExpanded` of the filtered row (sidebarTreeArrowNavigation.ts:30-38), so a
/// folder the search opened is open for the arrow keys: Right moves to its first child and Left
/// closes it, instead of acting on the live model where the folder is closed.
#[gpui_kit::test]
fn arrow_keys_follow_the_rows_search_opened(cx: &mut TestAppContext) {
    use gpui_kit::Focusable as _;

    let mut rig = rig(cx, json!({}), vec![sqlite("c1", "One")]);
    rig.open_tables();
    let folder = "c1:db:__tables";
    let t2 = "c1:db:__tables:t2";
    // Closed in the live tree, so only the search shows it open.
    rig.toggle(folder);
    assert!(!rig.read(|tree| tree.state().expanded.contains(folder)));
    rig.type_query("t2");
    rig.advance(400);
    assert_eq!(rig.rows(), ["c1", "c1:db", folder, t2]);

    let press = |rig: &mut Rig, keystrokes: &str| {
        let tree = rig.tree.clone();
        rig.cx.update(|window, cx| {
            let focus = tree.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        rig.cx.simulate_keystrokes(keystrokes);
        rig.cx.run_until_parked();
    };
    let select = |rig: &mut Rig, id: &str| {
        rig.update(|tree, cx| tree.select(id, Default::default(), cx));
    };

    select(&mut rig, folder);
    press(&mut rig, "right");
    assert_eq!(rig.read(|tree| tree.state().selected.clone()).as_deref(), Some(t2));
    assert_eq!(rig.rows(), ["c1", "c1:db", folder, t2], "Right does not close the folder");

    select(&mut rig, folder);
    press(&mut rig, "left");
    assert_eq!(rig.read(|tree| tree.state().selected.clone()).as_deref(), Some(folder), "Left stays on the folder");
    assert_eq!(rig.rows(), ["c1", "c1:db", folder], "Left closes the folder the search opened");
}
