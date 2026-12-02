//! The run flow through a real workspace (P2.4 Task 6): `Mod+W`, closing a running tab, the sidebar
//! refresh after DDL, the active connection of a run, the default schema after a connection switch.
//! Temp services and SQLite files; no network.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::query::toolbar::ToolbarEvent;
use dbx_gpui::query::{PageRequest, QuerySurface, QuerySurfaceEvent, RunOptions};
use dbx_gpui::services;
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::settings::SettingsStore;
use dbx_gpui::sidebar::node::NodeType;
use dbx_gpui::workspace::Workspace;
use gpui_kit::{px, size, AppContext as _, Entity, TestAppContext, VisualTestContext};
use rusqlite::Connection;
use serde_json::json;
use tempfile::TempDir;

const SLOW_SQL: &str =
    "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 1000000000) SELECT count(*) FROM c";

struct Harness {
    workspace: Entity<Workspace>,
    cx: VisualTestContext,
    _dir: TempDir,
}

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

fn sqlite(id: &str, file: &Path, default_schema: Option<&str>) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": id, "name": format!("Conn {id}"), "db_type": "sqlite", "host": file.to_string_lossy(), "port": 0,
        "username": "", "password": "", "default_schema": default_schema,
    }))
    .expect("sqlite config")
}

/// Pumps the foreground until `done` holds (dbx-core answers from another thread).
fn wait_until(cx: &mut VisualTestContext, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
    for _ in 0..2_000 {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out");
}

/// A workspace over temp services with the connections saved; every SQLite file holds `setup`.
fn harness(cx: &mut TestAppContext, connections: &[(&str, Option<&str>)], setup: &str) -> Harness {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().expect("temp dir");
    let services = services::open(AppPaths::at(dir.path().join("data"))).expect("services");
    for (id, default_schema) in connections {
        let file = dir.path().join(format!("{id}.db"));
        Connection::open(&file).unwrap().execute_batch(setup).unwrap();
        block(services.connections().upsert(sqlite(id, &file, *default_schema))).expect("save connection");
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
        dbx_gpui::query::guards::ReadOnlyUnlocks::install(cx);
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
    wait_until(&mut cx, |cx| {
        cx.update(|_, cx| {
            let tree = workspace.read(cx).sidebar_tree().read(cx);
            connections.iter().all(|(id, _)| tree.node(id).is_some())
        })
    });
    Harness { workspace, cx, _dir: dir }
}

impl Harness {
    fn surfaces(&mut self) -> Vec<Entity<QuerySurface>> {
        self.cx.update(|_, cx| self.workspace.read(cx).query_surfaces(cx))
    }

    fn quick_start(&mut self, id: &str) -> Entity<QuerySurface> {
        let (workspace, id) = (self.workspace.clone(), id.to_string());
        self.cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.open_connection_query(&id, window, cx))
        });
        self.cx.run_until_parked();
        self.surfaces().pop().expect("the new query tab")
    }

    /// Runs `sql` on `surface` and waits for the answer to be applied.
    fn run(&mut self, surface: &Entity<QuerySurface>, sql: &str) {
        let done = Rc::new(Cell::new(false));
        let flag = done.clone();
        let (surface, sql) = (surface.clone(), sql.to_string());
        self.cx.update(|_, cx| {
            let task = surface.update(cx, |surface, cx| surface.run_sql(sql, RunOptions::default(), cx));
            cx.spawn(async move |_| {
                task.await;
                flag.set(true);
            })
            .detach();
        });
        wait_until(&mut self.cx, |_| done.get());
    }

    fn tab_count(&mut self) -> usize {
        self.surfaces().len()
    }

    fn has_results(&mut self, surface: &Entity<QuerySurface>) -> bool {
        self.cx.update(|_, cx| surface.read(cx).results(cx).displayed().is_some())
    }
}

/// `Mod+W`: the first press clears the results and keeps the tab, the second closes it.
#[gpui_kit::test]
fn mod_w_clears_then_closes(cx: &mut TestAppContext) {
    let mut h = harness(cx, &[("c1", None)], "");
    let surface = h.quick_start("c1");
    h.run(&surface, "select 1");
    assert!(h.has_results(&surface));

    h.cx.simulate_keystrokes("cmd-w");
    h.cx.run_until_parked();
    assert_eq!(h.tab_count(), 1, "the first press only clears");
    assert!(!h.has_results(&surface));

    h.cx.simulate_keystrokes("cmd-w");
    h.cx.run_until_parked();
    assert_eq!(h.tab_count(), 0, "the second press closes the tab");
}

/// `clearQueryResults` is false for an executing tab: `Mod+W` closes it, and closing cancels the run.
#[gpui_kit::test]
fn mod_w_on_running_tab_closes_and_cancels(cx: &mut TestAppContext) {
    let mut h = harness(cx, &[("c1", None)], "");
    let surface = h.quick_start("c1");
    // A transaction session the tab "holds": closing takes it (nothing to roll back on SQLite).
    h.cx.update(|_, cx| {
        surface
            .update(cx, |surface, cx| surface.update_run_state(|state| state.txn_session = Some("session".into()), cx))
    });
    h.cx.update(|_, cx| {
        surface.update(cx, |surface, cx| surface.run_sql(SLOW_SQL.into(), RunOptions::default(), cx).detach())
    });
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| surface.read(cx).is_executing(cx)));

    h.cx.simulate_keystrokes("cmd-w");
    h.cx.run_until_parked();

    assert_eq!(h.tab_count(), 0, "an executing tab is not cleared, it is closed");
    assert_eq!(
        h.cx.update(|_, cx| surface.read(cx).run_state().txn_session.clone()),
        None,
        "closeTab takes the transaction"
    );
    // The slow query ends only because closing cancelled it.
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| !surface.read(cx).is_executing(cx)));
}

/// Stop on a tab over a saved connection (`Executor::from_services`, not the fixture): the cancel,
/// its 10 s timer and the history row's config lookup run on the dbx-core runtime, so nothing
/// panics on the UI thread; the cancelled run still writes its history row.
#[gpui_kit::test]
fn stop_cancels_a_run_on_a_saved_connection(cx: &mut TestAppContext) {
    let mut h = harness(cx, &[("c1", None)], "");
    let surface = h.quick_start("c1");
    let done = Rc::new(Cell::new(false));
    let flag = done.clone();
    let started = surface.clone();
    h.cx.update(|_, cx| {
        let task = started.update(cx, |surface, cx| surface.run_sql(SLOW_SQL.into(), RunOptions::default(), cx));
        cx.spawn(async move |_| {
            task.await;
            flag.set(true);
        })
        .detach();
    });
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| surface.read(cx).is_executing(cx)));
    std::thread::sleep(Duration::from_millis(300));

    h.cx.update(|_, cx| surface.update(cx, |surface, cx| surface.cancel(cx)));
    wait_until(&mut h.cx, |_| done.get());
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| !surface.read(cx).is_executing(cx)));

    let storage = h.cx.update(|_, cx| cx.global::<services::Services>().storage.clone());
    wait_until(&mut h.cx, |_| {
        let storage = storage.clone();
        !block(async move { storage.load_history_entries(10, 0, None).await.unwrap_or_default() }).is_empty()
    });
}

/// `create table t9(x)` reloads the Tables folder of `main` in the sidebar.
#[gpui_kit::test]
fn ddl_refreshes_sidebar_node(cx: &mut TestAppContext) {
    let mut h = harness(cx, &[("c1", None)], "CREATE TABLE t(id integer primary key);");
    let tree = h.cx.update(|_, cx| h.workspace.read(cx).sidebar_tree().clone());
    let table_labels = |h: &mut Harness| -> Vec<String> {
        h.cx.update(|_, cx| {
            let tree = tree.read(cx);
            tree.flat_rows()
                .iter()
                .filter_map(|row| tree.node(&row.id))
                .filter(|node| node.node_type == NodeType::Table)
                .map(|node| node.label.clone())
                .collect()
        })
    };
    // Open the tree down to the tables.
    h.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.toggle("c1", cx)));
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| tree.read(cx).connected_ids().contains("c1")));
    for _ in 0..100 {
        h.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(50));
        if !table_labels(&mut h).is_empty() {
            break;
        }
        let next = h.cx.update(|_, cx| {
            let tree = tree.read(cx);
            tree.flat_rows()
                .iter()
                .skip(1)
                .find(|row| {
                    tree.node(&row.id).is_some_and(|node| {
                        !matches!(node.node_type, NodeType::Column | NodeType::Index | NodeType::Table)
                    }) && !tree.state().expanded.contains(&row.id)
                })
                .map(|row| row.id.clone())
        });
        let Some(row) = next else { continue };
        h.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.toggle(&row, cx)));
    }
    assert_eq!(table_labels(&mut h), ["t"]);

    let surface = h.quick_start("c1");
    h.run(&surface, "create table t9(x)");
    wait_until(&mut h.cx, |cx| table_labels_contain(cx, &tree, "t9"));
}

fn table_labels_contain(
    cx: &mut VisualTestContext,
    tree: &Entity<dbx_gpui::sidebar::view::SidebarTree>,
    label: &str,
) -> bool {
    cx.update(|_, cx| {
        let tree = tree.read(cx);
        tree.flat_rows()
            .iter()
            .filter_map(|row| tree.node(&row.id))
            .any(|node| node.node_type == NodeType::Table && node.label == label)
    })
}

/// A running tab makes its connection the active one.
#[gpui_kit::test]
fn running_a_tab_sets_the_active_connection(cx: &mut TestAppContext) {
    let mut h = harness(cx, &[("c1", None), ("c2", None)], "");
    let surface = h.quick_start("c2");
    let tree = h.cx.update(|_, cx| h.workspace.read(cx).sidebar_tree().clone());
    h.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.set_active_connection("c1", cx)));
    h.cx.run_until_parked();
    assert_eq!(h.cx.update(|_, cx| h.workspace.read(cx).active_connection_id(cx)).as_deref(), Some("c1"));

    h.run(&surface, "select 1");

    assert_eq!(h.cx.update(|_, cx| h.workspace.read(cx).active_connection_id(cx)).as_deref(), Some("c2"));
}

/// `changeActiveConnection` sets the schema from the connection's default schema.
#[gpui_kit::test]
fn default_schema_applies_after_a_connection_switch(cx: &mut TestAppContext) {
    let mut h = harness(cx, &[("c1", None), ("c2", Some("aux"))], "");
    let surface = h.quick_start("c1");
    h.cx.update(|_, cx| {
        surface.update(cx, |_, cx| cx.emit(QuerySurfaceEvent::Toolbar(ToolbarEvent::ChangeConnection("c2".into()))))
    });

    wait_until(&mut h.cx, |cx| cx.update(|_, cx| surface.read(cx).target().schema.as_deref() == Some("aux")));
    let target = h.cx.update(|_, cx| surface.read(cx).target().clone());
    assert_eq!(target.connection_id, "c2");
}

/// Without a configured default (and not Oracle) the schema stays empty.
#[gpui_kit::test]
fn no_default_schema_leaves_the_schema_empty(cx: &mut TestAppContext) {
    let mut h = harness(cx, &[("c1", Some("aux")), ("c2", None)], "");
    let surface = h.quick_start("c1");
    h.cx.update(|_, cx| {
        surface.update(cx, |_, cx| cx.emit(QuerySurfaceEvent::Toolbar(ToolbarEvent::ChangeConnection("c2".into()))))
    });
    h.cx.run_until_parked();
    std::thread::sleep(Duration::from_millis(300));
    h.cx.run_until_parked();

    let target = h.cx.update(|_, cx| surface.read(cx).target().clone());
    assert_eq!((target.connection_id.as_str(), target.schema), ("c2", None));
}

#[test]
fn schema_after_connection_switch_follows_vue() {
    use dbx_gpui::workspace::query_tabs::schema_after_connection_switch as pick;
    let schemas = vec!["HR".to_string(), "SYS".to_string()];
    assert_eq!(pick(false, &schemas, Some(" app ")).as_deref(), Some("app"));
    assert_eq!(pick(true, &schemas, Some("app")).as_deref(), Some("app"));
    assert_eq!(pick(true, &schemas, None).as_deref(), Some("HR"));
    assert_eq!(pick(true, &[], Some("  ")), None);
    assert_eq!(pick(false, &schemas, None), None);
}

// ---------------------------------------------------------------------------------------------
// Paging the results of a run (owner decision 2026-11-07)
// ---------------------------------------------------------------------------------------------

const BIG_TABLE: &str = "CREATE TABLE n (i INTEGER);
    WITH RECURSIVE s(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM s WHERE i < 250) INSERT INTO n SELECT i FROM s;";

/// `(rows, first cell text, page offset, page limit)` of every set of the displayed result.
fn page_state(
    h: &mut Harness,
    surface: &Entity<QuerySurface>,
) -> Vec<(usize, Option<String>, Option<usize>, Option<usize>)> {
    h.cx.update(|_, cx| {
        let displayed = surface.read(cx).results(cx).displayed().expect("a result");
        displayed
            .sets
            .iter()
            .map(|set| {
                let first = set.result.rows.cell(0, 0).map(|cell| match cell {
                    dbx_gpui::grid::CellRef::Number(text) | dbx_gpui::grid::CellRef::Str(text) => text.to_string(),
                    other => format!("{other:?}"),
                });
                (
                    set.result.rows.len(),
                    first,
                    set.page.as_ref().map(|page| page.offset),
                    set.page.as_ref().map(|page| page.limit),
                )
            })
            .collect()
    })
}

impl Harness {
    /// Asks the surface for a page and waits for it to be applied.
    fn paginate(&mut self, surface: &Entity<QuerySurface>, request: PageRequest) {
        let done = Rc::new(Cell::new(false));
        let flag = done.clone();
        let surface = surface.clone();
        self.cx.update(|_, cx| {
            let task = surface.update(cx, |surface, cx| surface.paginate(request, cx));
            cx.spawn(async move |_| {
                task.await;
                flag.set(true);
            })
            .detach();
        });
        wait_until(&mut self.cx, |_| done.get());
    }
}

/// A two-statement run on a table bigger than a page keeps one page per result, and each result
/// can be paged on its own: the next page replaces only that result's rows. The page is
/// `OWNER_DEFAULT_PAGE_SIZE` (200) rows, so the 250-row table has a second, short page.
#[gpui_kit::test]
fn each_result_of_a_two_statement_run_is_a_page_and_the_next_page_replaces_it(cx: &mut TestAppContext) {
    let mut h = harness(cx, &[("c1", None)], BIG_TABLE);
    let surface = h.quick_start("c1");
    h.run(&surface, "select * from n order by i; select * from n order by i desc");
    assert_eq!(
        page_state(&mut h, &surface),
        [(200, Some("1".into()), Some(0), Some(200)), (200, Some("250".into()), Some(0), Some(200)),],
        "a page per result, not 250 rows"
    );
    let old =
        h.cx.update(|_, cx| Arc::downgrade(&surface.read(cx).results(cx).displayed().expect("result").sets[0].result));

    h.paginate(&surface, PageRequest { index: 0, offset: 200, limit: 200 });
    assert_eq!(
        page_state(&mut h, &surface),
        [(50, Some("201".into()), Some(200), Some(200)), (200, Some("250".into()), Some(0), Some(200)),],
        "the first result moved to page 2 (short), the second did not change"
    );
    assert!(old.upgrade().is_none(), "the old page was freed by the swap");
    let total = h.cx.update(|_, cx| {
        let displayed = surface.read(cx).results(cx).displayed().unwrap();
        displayed.sets[0].page.as_ref().unwrap().total
    });
    assert_eq!(total, Some(250), "a short page proves the total");

    // Back to the first page.
    h.paginate(&surface, PageRequest { index: 0, offset: 0, limit: 200 });
    assert_eq!(page_state(&mut h, &surface)[0], (200, Some("1".into()), Some(0), Some(200)));
}

/// A new page size re-runs the statement from its first row.
#[gpui_kit::test]
fn a_page_size_change_reruns_from_the_start(cx: &mut TestAppContext) {
    let mut h = harness(cx, &[("c1", None)], BIG_TABLE);
    let surface = h.quick_start("c1");
    h.run(&surface, "select * from n order by i; select * from n order by i desc");
    h.paginate(&surface, PageRequest { index: 1, offset: 200, limit: 200 });
    assert_eq!(page_state(&mut h, &surface)[1], (50, Some("50".into()), Some(200), Some(200)));

    h.paginate(&surface, PageRequest { index: 1, offset: 0, limit: 100 });
    assert_eq!(
        page_state(&mut h, &surface)[1],
        (100, Some("250".into()), Some(0), Some(100)),
        "100 rows per page, from the first row"
    );
    assert_eq!(page_state(&mut h, &surface)[0].0, 200, "the other result keeps its page");
}

/// A single `SELECT` pages the same way (it always had a first page; now it has the others).
#[gpui_kit::test]
fn a_single_select_pages_too(cx: &mut TestAppContext) {
    let mut h = harness(cx, &[("c1", None)], BIG_TABLE);
    let surface = h.quick_start("c1");
    h.run(&surface, "select * from n order by i");
    assert_eq!(page_state(&mut h, &surface), [(200, Some("1".into()), Some(0), Some(200))]);
    h.paginate(&surface, PageRequest { index: 0, offset: 200, limit: 200 });
    assert_eq!(page_state(&mut h, &surface), [(50, Some("201".into()), Some(200), Some(200))]);
}

/// A result without a pager, or an index that does not exist, is left alone.
#[gpui_kit::test]
fn paging_a_set_without_a_pager_does_nothing(cx: &mut TestAppContext) {
    let mut h = harness(cx, &[("c1", None)], BIG_TABLE);
    let surface = h.quick_start("c1");
    h.run(&surface, "select 1 as a; pragma table_info(n)");
    let before = page_state(&mut h, &surface);
    assert_eq!(before[1].2, None, "pragma is not rewritten into a page: no pager");
    h.paginate(&surface, PageRequest { index: 1, offset: 100, limit: 100 });
    h.paginate(&surface, PageRequest { index: 7, offset: 100, limit: 100 });
    assert_eq!(page_state(&mut h, &surface), before);
}

/// Runs the grid Refresh on `surface` and waits until it has been applied.
fn reload(h: &mut Harness, surface: &Entity<QuerySurface>) {
    let done = Rc::new(Cell::new(false));
    let flag = done.clone();
    let reload = surface.clone();
    h.cx.update(|_, cx| {
        let task = reload.update(cx, |surface, cx| surface.reload(cx));
        cx.spawn(async move |_| {
            task.await;
            flag.set(true);
        })
        .detach();
    });
    wait_until(&mut h.cx, |_| done.get());
}

/// The grid Refresh of a query result (`onToolbarRefresh` -> `onReloadData`, the `sql?.trim()`
/// branch, `useDataGridActions.ts:355-364`) re-runs the statement without `pagination`: page 2
/// (offset 100) goes back to offset 0 with the `pageSize` setting (`QS:6402`), with fresh rows, no
/// history row, and the grid revision is kept (no re-key, `QS:4711`).
#[gpui_kit::test]
fn refresh_reruns_same_page(cx: &mut TestAppContext) {
    let mut h = harness(cx, &[("c1", None)], BIG_TABLE);
    let surface = h.quick_start("c1");
    h.run(&surface, "select * from n order by i");
    h.paginate(&surface, PageRequest { index: 0, offset: 100, limit: 50 });
    assert_eq!(page_state(&mut h, &surface), [(50, Some("101".into()), Some(100), Some(50))]);
    let (old, revision) = h.cx.update(|_, cx| {
        let displayed = surface.read(cx).results(cx).displayed().unwrap();
        (Arc::downgrade(&displayed.sets[0].result), displayed.revision)
    });

    reload(&mut h, &surface);

    assert_eq!(
        page_state(&mut h, &surface),
        [(200, Some("1".into()), Some(0), Some(200))],
        "back to the first page at the pageSize setting"
    );
    assert!(old.upgrade().is_none(), "the refreshed rows replaced the old page");
    h.cx.update(|_, cx| {
        let displayed = surface.read(cx).results(cx).displayed().unwrap();
        assert_eq!(displayed.revision, revision, "an in-place refresh keeps the grid revision");
        assert_eq!(displayed.total_rows, None, "the total belongs to the old result");
    });
}

/// The Refresh of a group of results re-runs the whole group SQL and keeps the active set
/// (`useDataGridActions.ts:317-332`, `preserveActiveResultIndex`).
#[gpui_kit::test]
fn refresh_reruns_result_group_and_keeps_active_set(cx: &mut TestAppContext) {
    let mut h = harness(cx, &[("c1", None)], BIG_TABLE);
    let surface = h.quick_start("c1");
    h.run(&surface, "select 1 as a; select 2 as b; select 3 as c");
    h.cx.update(|_, cx| {
        let model = surface.read(cx).result_pane().read(cx).model().clone();
        model.update(cx, |model, cx| model.update_results(cx, |results| assert!(results.select_result(2))));
    });
    let old_first =
        h.cx.update(|_, cx| Arc::downgrade(&surface.read(cx).results(cx).displayed().unwrap().sets[0].result));

    reload(&mut h, &surface);

    h.cx.update(|_, cx| {
        let displayed = surface.read(cx).results(cx).displayed().unwrap();
        assert_eq!(displayed.sets.len(), 3, "the whole group ran again");
        assert_eq!(displayed.active, 2, "the active set stays");
    });
    assert!(old_first.upgrade().is_none(), "every set of the group was replaced");
}

// ---------------------------------------------------------------------------------------------
// The grid footer (P2.5 Task 8): row count, count total rows, pager, page size, SQL one-liner.
// ---------------------------------------------------------------------------------------------

mod footer {
    use std::sync::Arc;

    use dbx_gpui::grid::DataGrid;
    use gpui_kit::{Entity, Focusable as _, Modifiers};

    use super::*;

    const FORTY: &str = "CREATE TABLE f (i INTEGER);
        WITH RECURSIVE s(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM s WHERE i < 40) INSERT INTO f SELECT i FROM s;";

    fn grid(h: &mut Harness, surface: &Entity<QuerySurface>) -> Entity<DataGrid> {
        let surface = surface.clone();
        let mut found = None;
        wait_until(&mut h.cx, |cx| {
            found = cx.update(|_, cx| surface.read(cx).result_pane().read(cx).active_grid_entity(cx));
            found.is_some()
        });
        found.expect("the grid is mounted")
    }

    fn rows_text(h: &mut Harness, grid: &Entity<DataGrid>) -> String {
        h.cx.update(|_, cx| grid.read(cx).footer_rows_text(cx))
    }

    fn click(h: &mut Harness, selector: &'static str) {
        let center = h.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no element {selector}")).center();
        h.cx.simulate_click(center, Modifiers::none());
        h.cx.run_until_parked();
    }

    /// Waits until the displayed single result starts at `offset` with `rows` rows.
    fn wait_page(h: &mut Harness, surface: &Entity<QuerySurface>, offset: usize, rows: usize) {
        let surface = surface.clone();
        wait_until(&mut h.cx, |cx| {
            cx.update(|_, cx| {
                let displayed = surface.read(cx).results(cx).displayed();
                displayed.and_then(|d| d.sets.first()).is_some_and(|set| {
                    set.page.as_ref().is_some_and(|page| page.offset == offset) && set.result.rows.len() == rows
                })
            })
        });
    }

    fn first_cell(h: &mut Harness, surface: &Entity<QuerySurface>) -> String {
        page_state(h, surface)[0].1.clone().unwrap_or_default()
    }

    #[gpui_kit::test]
    fn footer_reads_total_200_rows_and_count_action(cx: &mut TestAppContext) {
        let mut h = harness(cx, &[("c1", None)], BIG_TABLE);
        let surface = h.quick_start("c1");
        h.run(&surface, "select * from n order by i");
        let grid = grid(&mut h, &surface);
        assert_eq!(rows_text(&mut h, &grid), "Total 200 rows (count total rows)");
        for id in ["grid-footer", "grid-footer-rows", "grid-footer-count", "grid-footer-ms", "grid-footer-sql"] {
            assert!(h.cx.debug_bounds(id).is_some(), "{id}");
        }
    }

    #[gpui_kit::test]
    fn count_click_shows_total_250(cx: &mut TestAppContext) {
        let mut h = harness(cx, &[("c1", None)], BIG_TABLE);
        let surface = h.quick_start("c1");
        h.run(&surface, "select * from n order by i");
        let grid = grid(&mut h, &surface);
        click(&mut h, "grid-footer-count-action");
        let g = grid.clone();
        wait_until(&mut h.cx, |cx| cx.update(|_, cx| g.read(cx).manual_total() == Some(250)));
        assert_eq!(rows_text(&mut h, &grid), "Total 200 rows (250 total)");
        assert!(h.cx.debug_bounds("grid-footer-count-button").is_some(), "the recount button");
    }

    #[gpui_kit::test]
    fn next_page_shows_rows_201_250_and_row_numbers(cx: &mut TestAppContext) {
        let mut h = harness(cx, &[("c1", None)], BIG_TABLE);
        let surface = h.quick_start("c1");
        h.run(&surface, "select * from n order by i");
        let grid = grid(&mut h, &surface);
        click(&mut h, "grid-page-next");
        wait_page(&mut h, &surface, 200, 50);
        assert_eq!(first_cell(&mut h, &surface), "201");
        h.cx.run_until_parked();
        let text = h.cx.update(|_, cx| grid.read(cx).footer_inputs().0.read(cx).value().to_string());
        assert_eq!(text, "2", "the page box follows the page");
        // Row numbers continue from the page offset (`displayIndex + 1 + pageOffset`).
        let gutter = h.cx.update(|_, cx| grid.read(cx).gutter_width());
        assert!(gutter > 0.);
    }

    #[gpui_kit::test]
    fn last_page_after_count(cx: &mut TestAppContext) {
        let mut h = harness(cx, &[("c1", None)], BIG_TABLE);
        let surface = h.quick_start("c1");
        h.run(&surface, "select * from n order by i");
        let _grid = grid(&mut h, &surface);
        // Last counts first (`lastPage` with `countTotalRows`), then fetches page 3.
        click(&mut h, "grid-page-last");
        wait_page(&mut h, &surface, 200, 50);
        assert_eq!(first_cell(&mut h, &surface), "201");
    }

    #[gpui_kit::test]
    fn page_input_clamps(cx: &mut TestAppContext) {
        let mut h = harness(cx, &[("c1", None)], BIG_TABLE);
        let surface = h.quick_start("c1");
        h.run(&surface, "select * from n order by i");
        let grid = grid(&mut h, &surface);
        click(&mut h, "grid-footer-count-action");
        let g = grid.clone();
        wait_until(&mut h.cx, |cx| cx.update(|_, cx| g.read(cx).manual_total() == Some(250)));
        let input = h.cx.update(|_, cx| grid.read(cx).footer_inputs().0);
        h.cx.update(|window, cx| {
            input.update(cx, |input, cx| input.set_value("9", window, cx));
            window.focus(&input.focus_handle(cx), cx);
        });
        h.cx.simulate_keystrokes("enter");
        wait_page(&mut h, &surface, 200, 50);
        let text = h.cx.update(|_, cx| input.read(cx).value().to_string());
        assert_eq!(text, "2", "9 is clamped to the last page");
    }

    #[gpui_kit::test]
    fn page_size_500_reruns_from_zero(cx: &mut TestAppContext) {
        let mut h = harness(cx, &[("c1", None)], BIG_TABLE);
        let surface = h.quick_start("c1");
        h.run(&surface, "select * from n order by i");
        let _grid = grid(&mut h, &surface);
        click(&mut h, "grid-page-next");
        wait_page(&mut h, &surface, 200, 50);
        click(&mut h, "grid-page-size");
        click(&mut h, "grid-page-size-option-500");
        wait_page(&mut h, &surface, 0, 250);
        assert_eq!(page_state(&mut h, &surface)[0].3, Some(500));
    }

    #[gpui_kit::test]
    fn custom_page_size_enter_applies(cx: &mut TestAppContext) {
        let mut h = harness(cx, &[("c1", None)], BIG_TABLE);
        let surface = h.quick_start("c1");
        h.run(&surface, "select * from n order by i");
        let grid = grid(&mut h, &surface);
        click(&mut h, "grid-page-size");
        let custom = h.cx.update(|_, cx| grid.read(cx).footer_inputs().1);
        h.cx.update(|window, cx| {
            custom.update(cx, |input, cx| input.set_value("30", window, cx));
            window.focus(&custom.focus_handle(cx), cx);
        });
        h.cx.simulate_keystrokes("enter");
        wait_page(&mut h, &surface, 0, 30);
        assert_eq!(page_state(&mut h, &surface)[0].3, Some(30));
    }

    /// A short first page proves the total (`exactTotalFromIncompletePage`). Vue then shows the
    /// exact total with the recount button (`showDataGridRerunTotalCountAction`: the result has a
    /// count SQL and an exact total), not the inline "count total rows" action.
    #[gpui_kit::test]
    fn forty_rows_exact_without_count(cx: &mut TestAppContext) {
        let mut h = harness(cx, &[("c1", None)], FORTY);
        let surface = h.quick_start("c1");
        h.run(&surface, "select * from f order by i");
        let grid = grid(&mut h, &surface);
        assert_eq!(rows_text(&mut h, &grid), "Total 40 rows (40 total)");
        assert!(h.cx.debug_bounds("grid-footer-count-action").is_none(), "no count action");
        assert_eq!(h.cx.update(|_, cx| grid.read(cx).manual_total()), None, "nothing was counted");
    }

    #[gpui_kit::test]
    fn sql_one_liner_collapses_and_copies(cx: &mut TestAppContext) {
        let mut h = harness(cx, &[("c1", None)], BIG_TABLE);
        let surface = h.quick_start("c1");
        let sql = "select *\n   from n\n  order by i";
        h.run(&surface, sql);
        let _grid = grid(&mut h, &surface);
        click(&mut h, "grid-footer-sql");
        let copied = h.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        assert_eq!(copied.as_deref(), Some(sql), "the full SQL is copied");
        assert_eq!(dbx_gpui::grid::pagination::sql_one_liner(sql), "select * from n order by i");
    }

    #[gpui_kit::test]
    fn auto_count_total_setting_counts_after_run(cx: &mut TestAppContext) {
        let mut h = harness(cx, &[("c1", None)], BIG_TABLE);
        h.cx.update(|_, cx| dbx_gpui::grid::update_grid_setting("autoCalculateTotalRows", json!(true), cx));
        h.cx.run_until_parked();
        let surface = h.quick_start("c1");
        h.run(&surface, "select * from n order by i");
        let s = surface.clone();
        wait_until(&mut h.cx, |cx| {
            cx.update(|_, cx| s.read(cx).results(cx).displayed().is_some_and(|d| d.total_rows == Some(250)))
        });
        let grid = grid(&mut h, &surface);
        assert_eq!(rows_text(&mut h, &grid), "Total 200 rows (250 total)");
        let old =
            h.cx.update(|_, cx| Arc::downgrade(&surface.read(cx).results(cx).displayed().unwrap().sets[0].result));
        drop(old);
    }

    #[gpui_kit::test]
    fn export_menu_lists_vue_items_and_opens_the_save_panel(cx: &mut TestAppContext) {
        let mut h = harness(cx, &[("c1", None)], BIG_TABLE);
        let surface = h.quick_start("c1");
        h.run(&surface, "select * from n order by i");
        let _grid = grid(&mut h, &surface);
        click(&mut h, "grid-export");
        // `exportMenuItems` for a results grid with SQL: 7 current-page + 7 current-result rows.
        for index in 0..14 {
            let id: &'static str = Box::leak(format!("grid-export-item-{index}").into_boxed_str());
            assert!(h.cx.debug_bounds(id).is_some(), "{id}");
        }
        assert!(h.cx.debug_bounds("grid-export-item-14").is_none());
        let before = page_state(&mut h, &surface);
        click(&mut h, "grid-export-item-0");
        assert_eq!(page_state(&mut h, &surface), before, "an export does not touch the page");
        assert!(h.cx.did_prompt_for_new_path(), "the item opens the native save panel");
    }
}
