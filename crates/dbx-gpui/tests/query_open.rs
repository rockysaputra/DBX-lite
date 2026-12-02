//! Every way to open a query tab (P2.4 Task 4): the toolbar, `Mod+T`, the welcome screen, the
//! sidebar menus. A real workspace over temp services and SQLite files; no network.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::query::fixture;
use dbx_gpui::query::target::ContextSource;
use dbx_gpui::query::QuerySurface;
use dbx_gpui::services::{self, Services};
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::settings::SettingsStore;
use dbx_gpui::sidebar::menus::GenerateSql;
use dbx_gpui::sidebar::node::{NodeType, TreeNode};
use dbx_gpui::sidebar::view::{SelectModifiers, SidebarEvent};
use dbx_gpui::workspace::shortcuts::NewQuery;
use dbx_gpui::workspace::title_bar::Toast;
use dbx_gpui::workspace::Workspace;
use gpui_kit::{px, size, AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext};
use rusqlite::Connection;
use serde_json::json;
use tempfile::TempDir;

struct Harness {
    workspace: Entity<Workspace>,
    cx: VisualTestContext,
    dir: TempDir,
}

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

fn sqlite(id: &str, name: &str, file: &Path) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": id, "name": name, "db_type": "sqlite", "host": file.to_string_lossy(), "port": 0,
        "username": "", "password": "",
    }))
    .expect("sqlite config")
}

/// Pumps the foreground until `done` holds (dbx-core answers from another thread).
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

/// A workspace over temp services with `connections` saved. SQLite files named `<id>.db` hold
/// `setup` (run on every file).
fn harness(cx: &mut TestAppContext, ids: &[&str], setup: &str) -> Harness {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().expect("temp dir");
    let services = services::open(AppPaths::at(dir.path().join("data"))).expect("services");
    for id in ids {
        let file = dir.path().join(format!("{id}.db"));
        Connection::open(&file).unwrap().execute_batch(setup).unwrap();
        block(services.connections().upsert(sqlite(id, &format!("Conn {id}"), &file))).expect("save connection");
    }
    let rt = services::runtime().unwrap();
    let settings = SettingsStore::open(services.storage.clone(), rt).expect("settings");
    let editor_settings = EditorSettingsView::load(&services.storage, rt);
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        dbx_gpui::editor::init(cx);
        cx.set_global(services);
        cx.set_global(settings);
        cx.set_global(editor_settings);
        cx.set_global(I18n::new(Locale::En));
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
    wait_until(&mut cx, |cx| cx.update(|_, cx| workspace.read(cx).connections_loaded()));
    // The tree gets its rows in the same load.
    wait_until(&mut cx, |cx| {
        cx.update(|_, cx| {
            let tree = workspace.read(cx).sidebar_tree().read(cx);
            ids.iter().all(|id| tree.node(id).is_some())
        })
    });
    Harness { workspace, cx, dir }
}

impl Harness {
    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.cx.run_until_parked();
    }

    fn surfaces(&mut self) -> Vec<Entity<QuerySurface>> {
        self.cx.update(|_, cx| self.workspace.read(cx).query_surfaces(cx))
    }

    /// (connection id, database) of every query tab, in tab order.
    fn targets(&mut self) -> Vec<(String, String)> {
        let surfaces = self.surfaces();
        self.cx.update(|_, cx| {
            surfaces
                .iter()
                .map(|surface| {
                    let target = surface.read(cx).target().clone();
                    (target.connection_id, target.database)
                })
                .collect()
        })
    }

    fn sql(&mut self, surface: &Entity<QuerySurface>) -> String {
        self.cx.update(|_, cx| surface.read(cx).editor().read(cx).text(cx))
    }

    fn new_query(&mut self) {
        let workspace = self.workspace.clone();
        self.cx.update(|window, cx| workspace.update(cx, |workspace, cx| workspace.new_query(window, cx)));
        self.cx.run_until_parked();
    }

    fn quick_start(&mut self, id: &str) {
        let workspace = self.workspace.clone();
        let id = id.to_string();
        self.cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.open_connection_query(&id, window, cx))
        });
        self.cx.run_until_parked();
    }

    fn tree(&mut self) -> Entity<dbx_gpui::sidebar::view::SidebarTree> {
        self.cx.update(|_, cx| self.workspace.read(cx).sidebar_tree().clone())
    }

    /// Opens rows (database, folders) of connection `id` until a table row shows, then returns the
    /// ids of the table rows.
    fn expand_to_tables(&mut self, id: &str) -> Vec<String> {
        let tree = self.tree();
        let toggle = |cx: &mut VisualTestContext, row: &str| {
            let row = row.to_string();
            cx.update(|_, cx| tree.update(cx, |tree, cx| tree.toggle(&row, cx)));
        };
        toggle(&mut self.cx, id);
        wait_until(&mut self.cx, |cx| cx.update(|_, cx| tree.read(cx).connected_ids().contains(id)));
        for _ in 0..100 {
            self.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(50));
            let rows = self.cx.update(|_, cx| tree.read(cx).flat_rows());
            let tables: Vec<String> = self.cx.update(|_, cx| {
                rows.iter()
                    .filter(|row| tree.read(cx).node(&row.id).is_some_and(|node| node.node_type == NodeType::Table))
                    .map(|row| row.id.clone())
                    .collect()
            });
            if !tables.is_empty() {
                return tables;
            }
            // Open the first closed row that can hold more rows (a database, a folder).
            let next = self.cx.update(|_, cx| {
                let tree = tree.read(cx);
                rows.iter()
                    .skip(1)
                    .find(|row| {
                        tree.node(&row.id).is_some_and(|node| {
                            !matches!(node.node_type, NodeType::Column | NodeType::Index | NodeType::Table)
                        }) && !tree.state().expanded.contains(&row.id)
                    })
                    .map(|row| row.id.clone())
            });
            match next {
                Some(row) => toggle(&mut self.cx, &row),
                None => continue,
            }
        }
        panic!("no table row under {id}");
    }

    fn node(&mut self, id: &str) -> TreeNode {
        let tree = self.tree();
        self.cx.update(|_, cx| tree.read(cx).node(id).cloned().unwrap_or_else(|| panic!("no node {id}")))
    }

    fn emit(&mut self, event: SidebarEvent) {
        let tree = self.tree();
        self.cx.update(|_, cx| tree.update(cx, |_, cx| cx.emit(event)));
        self.cx.run_until_parked();
    }

    fn toast(&mut self) -> Option<String> {
        self.cx.update(|_, cx| Toast::message(cx)).map(|message| message.to_string())
    }
}

const TWO_TABLES: &str =
    "CREATE TABLE t(id integer primary key, name text); CREATE TABLE t2(id integer primary key, v text);";

/// `newQuery` with a query tab in front: the new tab takes that tab's connection and database.
#[gpui_kit::test]
fn toolbar_new_query_uses_active_tab_target(cx: &mut TestAppContext) {
    let mut h = harness(cx, &["c1", "c2"], "");
    h.quick_start("c2");
    assert_eq!(h.targets(), [("c2".to_string(), "main".to_string())]);
    h.click("toolbar-new-query");
    assert_eq!(h.targets(), [("c2".to_string(), "main".to_string()), ("c2".to_string(), "main".to_string())]);
    // The tab in front wins over the first connection: activate a tab of c1, then ask again.
    h.quick_start("c1");
    h.click("toolbar-new-query");
    let targets = h.targets();
    assert_eq!(targets.len(), 4);
    assert_eq!(targets[3].0, "c1");
    assert_eq!(h.cx.update(|_, cx| h.workspace.read(cx).new_query_context_source()), ContextSource::Tab);
}

/// A table row selected in the sidebar prefills `SELECT * FROM <table>` and the caret ends the text.
#[gpui_kit::test]
fn new_query_from_sidebar_table_prefills_select(cx: &mut TestAppContext) {
    let mut h = harness(cx, &["c1"], TWO_TABLES);
    let tables = h.expand_to_tables("c1");
    let table = tables.iter().find(|id| h.node(id).label == "t").expect("table t").clone();
    let tree = h.tree();
    h.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.select(&table, SelectModifiers::default(), cx)));
    h.cx.run_until_parked();
    assert_eq!(h.cx.update(|_, cx| h.workspace.read(cx).new_query_context_source()), ContextSource::Sidebar);

    h.new_query();
    let surfaces = h.surfaces();
    assert_eq!(surfaces.len(), 1);
    let surface = &surfaces[0];
    let sql = h.sql(surface);
    assert!(sql.starts_with("SELECT * FROM ") && sql.ends_with("\"t\""), "{sql}");
    let caret = h.cx.update(|_, cx| surface.read(cx).editor().read(cx).cursor(cx));
    assert_eq!(caret, sql.len(), "the caret is at the end of the prefill");
}

/// No tab, no selection and no active connection: the first connection, its default database.
#[gpui_kit::test]
fn new_query_without_context_uses_first_connection_and_refreshes_default_db(cx: &mut TestAppContext) {
    let mut h = harness(cx, &["c1", "c2"], "");
    h.new_query();
    assert_eq!(h.targets(), [("c1".to_string(), "main".to_string())]);
    // The connection opens in the background and the database list settles the tab's database.
    let tree = h.tree();
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| tree.read(cx).connected_ids().contains("c1")));
    assert_eq!(h.targets(), [("c1".to_string(), "main".to_string())]);
    assert_eq!(h.cx.update(|_, cx| h.workspace.read(cx).active_connection_id(cx)).as_deref(), Some("c1"));
}

#[gpui_kit::test]
fn new_query_disabled_without_connections(cx: &mut TestAppContext) {
    let mut h = harness(cx, &[], "");
    // Both buttons render disabled and do nothing.
    h.click("toolbar-new-query");
    h.click("welcome-new-query");
    assert!(h.surfaces().is_empty());
    // `Mod+T` does nothing either.
    h.cx.dispatch_action(NewQuery);
    h.cx.run_until_parked();
    assert!(h.surfaces().is_empty());
    assert!(!h.cx.update(|_, cx| h.workspace.read(cx).can_new_query()));
}

#[gpui_kit::test]
fn new_query_shortcut_opens_a_tab_when_connections_exist(cx: &mut TestAppContext) {
    let mut h = harness(cx, &["c1"], "");
    h.cx.dispatch_action(NewQuery);
    h.cx.run_until_parked();
    assert_eq!(h.targets(), [("c1".to_string(), "main".to_string())]);
    // The welcome screen (and its New Query button) shows only while no tab is open.
    assert!(h.cx.debug_bounds("welcome-new-query").is_none(), "an open tab replaces the welcome screen");
}

#[gpui_kit::test]
fn quick_start_row_opens_query_on_default_database(cx: &mut TestAppContext) {
    let mut h = harness(cx, &["c1", "c2"], "");
    h.click("welcome-recent-c2");
    assert_eq!(h.targets(), [("c2".to_string(), "main".to_string())]);
    wait_until(&mut h.cx, |cx| {
        let tree = cx.update(|_, cx| h.workspace.read(cx).sidebar_tree().clone());
        cx.update(|_, cx| tree.read(cx).connected_ids().contains("c2"))
    });
    assert_eq!(h.cx.update(|_, cx| h.workspace.read(cx).active_connection_id(cx)).as_deref(), Some("c2"));
}

#[gpui_kit::test]
fn sidebar_new_query_on_database_node_targets_it(cx: &mut TestAppContext) {
    let mut h = harness(cx, &["c1"], TWO_TABLES);
    let tables = h.expand_to_tables("c1");
    // The database row above the tables.
    let table = h.node(&tables[0]);
    let database = table.database.clone().expect("a table has a database");
    let mut node = TreeNode::new("c1:db", "db", NodeType::Database);
    node.connection_id = Some("c1".into());
    node.database = Some(database.clone());
    h.emit(SidebarEvent::NewQuery { node });
    assert_eq!(h.targets(), [("c1".to_string(), database)]);
}

/// New Query on a table row opens the SELECT template (`SELECT *` without columns) that wraps lines.
#[gpui_kit::test]
fn sidebar_new_query_on_table_node_opens_select_template(cx: &mut TestAppContext) {
    let mut h = harness(cx, &["c1"], TWO_TABLES);
    let tables = h.expand_to_tables("c1");
    let node = h.node(&tables[0]);
    h.emit(SidebarEvent::NewQuery { node });
    let surfaces = h.surfaces();
    assert_eq!(surfaces.len(), 1);
    let sql = h.sql(&surfaces[0]);
    assert!(sql.starts_with("SELECT *\nFROM "), "{sql}");
    assert!(h.cx.update(|_, cx| surfaces[0].read(cx).force_word_wrap()));
}

#[gpui_kit::test]
fn generate_insert_lists_columns(cx: &mut TestAppContext) {
    let mut h = harness(cx, &["c1"], TWO_TABLES);
    let tables = h.expand_to_tables("c1");
    let id = tables.iter().find(|id| h.node(id).label == "t").expect("table t").clone();
    let node = h.node(&id);
    h.emit(SidebarEvent::GenerateSql { kind: GenerateSql::Insert, active: node.clone(), targets: vec![node] });
    let mut surfaces = h.surfaces();
    for _ in 0..100 {
        if !surfaces.is_empty() {
            break;
        }
        h.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
        surfaces = h.surfaces();
    }
    assert_eq!(surfaces.len(), 1);
    let sql = h.sql(&surfaces[0]);
    assert!(sql.starts_with("INSERT INTO "), "{sql}");
    // `id integer primary key` is SQLite's rowid alias: dbx-core reports it as `autoincrement`, and
    // the template leaves auto-generated columns out (`isAutoGeneratedColumn`), as Vue does.
    assert!(sql.contains("(\"name\")"), "{sql}");
    assert!(!sql.contains("\"id\""), "{sql}");
    assert!(sql.contains("VALUES ('name_value');"), "{sql}");
}

#[gpui_kit::test]
fn generate_select_two_tables_one_tab_titled(cx: &mut TestAppContext) {
    let mut h = harness(cx, &["c1"], TWO_TABLES);
    let tables = h.expand_to_tables("c1");
    let first = tables.iter().find(|id| h.node(id).label == "t").expect("t").clone();
    let second = tables.iter().find(|id| h.node(id).label == "t2").expect("t2").clone();
    let (a, b) = (h.node(&first), h.node(&second));
    h.emit(SidebarEvent::GenerateSql { kind: GenerateSql::Select, active: a.clone(), targets: vec![a, b] });
    let mut surfaces = h.surfaces();
    for _ in 0..100 {
        if !surfaces.is_empty() {
            break;
        }
        h.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
        surfaces = h.surfaces();
    }
    assert_eq!(surfaces.len(), 1, "several tables give one tab");
    let title = h.cx.update(|_, cx| surfaces[0].read(cx).title(false, cx));
    assert_eq!(title.as_ref(), "SELECT - t, t2");
    let sql = h.sql(&surfaces[0]);
    assert!(sql.contains("FROM \"main\".\"t\";\n\nSELECT"), "{sql}");
    assert!(sql.ends_with(";\n"), "{sql}");
    // The same request again finds the tab by its title instead of opening a second one.
    let (a, b) = (h.node(&first), h.node(&second));
    h.emit(SidebarEvent::GenerateSql { kind: GenerateSql::Select, active: a.clone(), targets: vec![a, b] });
    std::thread::sleep(Duration::from_millis(200));
    h.cx.run_until_parked();
    assert_eq!(h.surfaces().len(), 1);
}

#[gpui_kit::test]
fn generate_ddl_is_enabled(cx: &mut TestAppContext) {
    let mut h = harness(cx, &["c1"], TWO_TABLES);
    let tables = h.expand_to_tables("c1");
    let tree = h.tree();
    let entries = h.cx.update(|_, cx| tree.read(cx).menu_entries(&tables[0], cx));
    let generate =
        entries.iter().find(|entry| entry.key.text_key() == "contextMenu.generateSql").expect("Generate SQL");
    let state: Vec<(String, bool)> =
        generate.children.iter().map(|child| (child.key.text_key().to_string(), child.is_enabled())).collect();
    assert_eq!(
        state,
        [("SELECT", true), ("INSERT", true), ("UPDATE", true), ("DELETE", true), ("DDL", true)]
            .map(|(name, enabled)| (name.to_string(), enabled))
    );
}

/// A SQLite file in a directory that does not exist: the connect fails, the tab stays (as in Vue).
#[gpui_kit::test]
fn connect_failure_toasts_and_keeps_tab(cx: &mut TestAppContext) {
    let mut h = harness(cx, &[], "");
    let missing = h.dir.path().join("no-such-dir").join("x.db");
    let services = h.cx.update(|_, cx| cx.global::<Services>().clone());
    block(services.connections().upsert(sqlite("bad", "Bad", &missing))).expect("save");
    let workspace = h.workspace.clone();
    h.cx.update(|_, cx| workspace.update(cx, |workspace, cx| workspace.reload_connections(cx)));
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| workspace.read(cx).sidebar_connections().len() == 1));
    h.new_query();
    assert_eq!(h.targets().len(), 1);
    let tree = h.tree();
    wait_until(&mut h.cx, |cx| {
        cx.update(|_, cx| tree.read(cx).connecting_ids().is_empty()) && cx.update(|_, cx| Toast::message(cx)).is_some()
    });
    let toast = h.toast().expect("a toast");
    assert!(toast.starts_with("Connection failed:"), "{toast}");
    assert_eq!(h.targets().len(), 1, "the tab stays open");
}

/// A connection of a family whose runner is not built yet (MongoDB; Redis runs since P5.4) opens a tab with Run disabled.
#[gpui_kit::test]
fn non_sql_connection_opens_tab_with_run_disabled(cx: &mut TestAppContext) {
    let mut h = harness(cx, &[], "");
    let services = h.cx.update(|_, cx| cx.global::<Services>().clone());
    let redis: ConnectionConfig = serde_json::from_value(json!({
        "id": "r1", "name": "Cache", "db_type": "mongodb", "host": "127.0.0.1", "port": 1,
        "username": "", "password": "",
    }))
    .unwrap();
    block(services.connections().upsert(redis)).expect("save");
    let workspace = h.workspace.clone();
    h.cx.update(|_, cx| workspace.update(cx, |workspace, cx| workspace.reload_connections(cx)));
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| workspace.read(cx).sidebar_connections().len() == 1));
    h.new_query();
    let surfaces = h.surfaces();
    assert_eq!(surfaces.len(), 1);
    assert!(!h.cx.update(|_, cx| surfaces[0].read(cx).run_enabled()));
}

#[gpui_kit::test]
fn tab_title_conn_at_db_and_compact(cx: &mut TestAppContext) {
    let mut h = harness(cx, &["c1"], "");
    h.quick_start("c1");
    let surfaces = h.surfaces();
    let (full, compact) =
        h.cx.update(|_, cx| (surfaces[0].read(cx).title(false, cx), surfaces[0].read(cx).title(true, cx)));
    assert_eq!(full.as_ref(), "Conn c1@main");
    assert_eq!(compact.as_ref(), "Conn c1");
    // The strip shows the full form by default.
    let id = h.cx.update(|_, cx| surfaces[0].read(cx).tab_id().to_string());
    let selector: &'static str = Box::leak(format!("tab-pill-{id}").into_boxed_str());
    assert!(h.cx.debug_bounds(selector).is_some());
}

/// `DBX_GPUI_FIXTURE=1` goes through `fixture::open_fixture_surface`: the fixture session is the target.
#[gpui_kit::test]
fn fixture_launch_still_opens_surface(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().expect("temp dir");
    let services = services::open(AppPaths::at(dir.path().join("app-data"))).expect("services");
    let rt = services::runtime().unwrap();
    let settings = SettingsStore::open(services.storage.clone(), rt).expect("settings");
    let editor_settings = EditorSettingsView::load(&services.storage, rt);
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        dbx_gpui::editor::init(cx);
        cx.set_global(services);
        cx.set_global(settings);
        cx.set_global(editor_settings);
        cx.set_global(I18n::new(Locale::En));
        dbx_gpui::workspace::shortcuts::init(cx);
    });
    let root = fixture::FixtureRoot::create().expect("fixture root");
    let session = fixture::open_fixture_session(&root).expect("fixture session");
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        let workspace = cx.new(|cx| {
            let surface = fixture::open_fixture_surface(&session, true, window, cx);
            Workspace::with_query_surface(surface, window, cx)
        });
        *out.borrow_mut() = Some(workspace.clone());
        gpui_kit::component::Root::new(workspace, window, cx)
    });
    let workspace = slot.borrow_mut().take().expect("workspace");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    let surface = cx.update(|_, cx| workspace.read(cx).query_surface().cloned()).expect("the fixture surface");
    cx.update(|_, cx| {
        let target = surface.read(cx).target().clone();
        assert_eq!(target.database, "main");
        assert_eq!(surface.read(cx).title(false, cx).as_ref(), "fixture.sqlite@main");
    });
    // `DEFAULT_SQL` runs: one result with the three users.
    wait_until(&mut cx, |cx| cx.update(|_, cx| surface.read(cx).results(cx).displayed().is_some()));
    cx.update(|_, cx| {
        let displayed = surface.read(cx).results(cx).displayed().expect("a result");
        assert_eq!(displayed.active_set().map(|set| set.result.rows.len()), Some(3));
    });
    drop(root);
}
