//! Table-data tabs end to end on SQLite (P2.6 Task 2): opening from the sidebar, the reuse rules,
//! the data header, keyset paging over a 250-row keyed table (forward, back, jump), OFFSET paging
//! of a keyless table, Count, the automatic count and Refresh. Temp services and SQLite files.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::services;
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::settings::SettingsStore;
use dbx_gpui::sidebar::node::{NodeType, TreeNode};
use dbx_gpui::sidebar::view::SidebarEvent;
use dbx_gpui::table_data::sql::PageCursor;
use dbx_gpui::table_data::{LoadIntent, TableDataSurface};
use dbx_gpui::workspace::Workspace;
use gpui_kit::{px, size, AppContext as _, Entity, TestAppContext, VisualTestContext};
use rusqlite::Connection;
use serde_json::{json, Value};
use tempfile::TempDir;

struct Harness {
    workspace: Entity<Workspace>,
    cx: VisualTestContext,
    _dir: TempDir,
}

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

fn sqlite(id: &str, file: &Path) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": id, "name": format!("Conn {id}"), "db_type": "sqlite", "host": file.to_string_lossy(), "port": 0,
        "username": "", "password": "",
    }))
    .expect("sqlite config")
}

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

/// 250 keyed rows, a second keyed table and a keyless table.
fn setup_sql() -> String {
    let mut sql = String::from(
        "CREATE TABLE items(id integer primary key, name text); CREATE TABLE t2(id integer primary key, v text); \
         CREATE TABLE logs(a text);",
    );
    for id in 1..=250 {
        sql.push_str(&format!("INSERT INTO items VALUES ({id}, 'n{id}'); INSERT INTO logs VALUES ('l{id}');"));
    }
    // P2.6 Task 6: a composite key, two identical keyless rows, a CHECK that a save can violate.
    sql.push_str(
        "CREATE TABLE pairs(a integer, b integer, v text, PRIMARY KEY(a, b)); \
         INSERT INTO pairs VALUES (1, 1, 'x'), (1, 2, 'y'), (2, 1, 'z'); \
         CREATE TABLE dups(x text); INSERT INTO dups VALUES ('same'), ('same'); \
         CREATE TABLE checked(id integer primary key, n integer CHECK (n > 0)); INSERT INTO checked VALUES (1, 5);",
    );
    sql
}

fn harness(cx: &mut TestAppContext, settings_patch: Value) -> Harness {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().expect("temp dir");
    let services = services::open(AppPaths::at(dir.path().join("data"))).expect("services");
    let file = dir.path().join("c1.db");
    Connection::open(&file).unwrap().execute_batch(&setup_sql()).unwrap();
    block(services.connections().upsert(sqlite("c1", &file))).expect("save connection");
    let rt = services::runtime().unwrap();
    let settings = SettingsStore::open(services.storage.clone(), rt).expect("settings");
    let mut editor_settings = EditorSettingsView::load(&services.storage, rt);
    for (key, value) in settings_patch.as_object().into_iter().flatten() {
        editor_settings.set_raw(key, value.clone());
    }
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
    wait_until(&mut cx, |cx| cx.update(|_, cx| workspace.read(cx).sidebar_tree().read(cx).node("c1").is_some()));
    Harness { workspace, cx, _dir: dir }
}

impl Harness {
    /// Opens the tree down to the table rows and returns the node labelled `label`.
    fn table(&mut self, label: &str) -> TreeNode {
        let tree = self.cx.update(|_, cx| self.workspace.read(cx).sidebar_tree().clone());
        if !self.cx.update(|_, cx| tree.read(cx).connected_ids().contains("c1")) {
            self.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.toggle("c1", cx)));
            wait_until(&mut self.cx, |cx| cx.update(|_, cx| tree.read(cx).connected_ids().contains("c1")));
        }
        for _ in 0..200 {
            self.cx.run_until_parked();
            let found = self.cx.update(|_, cx| {
                let tree = tree.read(cx);
                tree.flat_rows()
                    .iter()
                    .filter_map(|row| tree.node(&row.id))
                    .find(|node| node.node_type == NodeType::Table && node.label == label)
                    .cloned()
            });
            if let Some(node) = found {
                return node;
            }
            let next = self.cx.update(|_, cx| {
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
            if let Some(row) = next {
                self.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.toggle(&row, cx)));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("no table {label}");
    }

    fn open(&mut self, node: TreeNode, new_tab: bool, preview: bool) {
        let tree = self.cx.update(|_, cx| self.workspace.read(cx).sidebar_tree().clone());
        self.cx.update(|_, cx| tree.update(cx, |_, cx| cx.emit(SidebarEvent::OpenData { node, new_tab, preview })));
    }

    fn data_tabs(&mut self) -> Vec<Entity<TableDataSurface>> {
        self.cx.update(|_, cx| self.workspace.read(cx).data_surfaces(cx).into_iter().map(|(_, s)| s).collect())
    }

    fn active(&mut self) -> Entity<TableDataSurface> {
        self.cx.update(|_, cx| self.workspace.read(cx).active_data_surface(cx)).expect("a data tab in front")
    }

    /// Waits until `surface` shows a page and has finished loading (and its metadata, if asked).
    fn settle(&mut self, surface: &Entity<TableDataSurface>, with_meta: bool) {
        wait_until(&mut self.cx, |cx| {
            cx.update(|window, cx| {
                surface.update(cx, |s, cx| s.ensure_grid(window, cx));
                let s = surface.read(cx);
                s.grid().is_some() && !s.is_loading() && (!with_meta || s.table_meta().is_some())
            })
        });
    }

    fn page(&mut self, surface: &Entity<TableDataSurface>, offset: usize, limit: usize, intent: LoadIntent) {
        let s = surface.clone();
        self.cx.update(|_, cx| s.update(cx, |s, cx| s.load(offset, limit, intent, cx)).detach());
        self.settle(surface, false);
    }

    /// The first column of the rows on screen.
    fn ids(&mut self, surface: &Entity<TableDataSurface>) -> Vec<Value> {
        self.cx.update(|_, cx| {
            let grid = surface.read(cx).grid().expect("grid").read(cx);
            let result = grid.result();
            (0..result.rows.len())
                .map(|row| result.rows.cell(row, 0).map(|c| c.to_value()).unwrap_or(Value::Null))
                .collect()
        })
    }
}

fn range(from: i64, to: i64) -> Vec<Value> {
    (from..=to).map(|id| json!(id)).collect()
}

/// A plain click on a table (`scheduleOpenData`) opens one data tab with page one, titled
/// `table@database`, with the data header row (36 px, 12 px text, chips padded 8 / 2).
#[gpui_kit::test]
fn single_click_opens_data_tab(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}));
    let node = h.table("items");
    h.open(node, false, true);
    let surface = h.active();
    h.settle(&surface, true);
    assert_eq!(h.data_tabs().len(), 1);
    assert_eq!(h.ids(&surface), range(1, 200));
    let title = h.cx.update(|_, cx| surface.read(cx).title(false, cx).to_string());
    assert!(title.starts_with("items@"), "{title}");
    // data_header_metrics
    let header = h.cx.debug_bounds("data-header").expect("data header");
    assert_eq!(f32::from(header.size.height), 36.);
    assert!(h.cx.debug_bounds("data-header-table").is_some());
    assert!(h.cx.debug_bounds("data-header-connection").is_some());
    assert!(h.cx.debug_bounds("data-header-columns").is_some(), "the column chip shows with metadata");
    assert_eq!(dbx_gpui::table_data::header::DATA_HEADER_TEXT_SIZE, 12.);
    assert_eq!((dbx_gpui::table_data::header::CHIP_PADDING_X, dbx_gpui::table_data::header::CHIP_PADDING_Y), (8., 2.));
}

/// View in New Tab (and the Alt click) always opens another tab, even for the same table.
#[gpui_kit::test]
fn view_in_new_tab_always_opens(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}));
    let node = h.table("items");
    h.open(node.clone(), true, false);
    h.open(node, true, false);
    h.cx.run_until_parked();
    assert_eq!(h.data_tabs().len(), 2);
}

/// `same-table` (default): opening the table again activates its tab instead of a second one.
#[gpui_kit::test]
fn same_table_reuses_and_resets(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}));
    let items = h.table("items");
    h.open(items.clone(), false, true);
    let surface = h.active();
    h.settle(&surface, true);
    h.open(items, false, false);
    h.cx.run_until_parked();
    assert_eq!(h.data_tabs().len(), 1);
    // Another table opens its own tab in `same-table` mode.
    let t2 = h.table("t2");
    h.open(t2, false, false);
    h.cx.run_until_parked();
    assert_eq!(h.data_tabs().len(), 2);
}

/// `active-tab`: the active idle data tab of the database is reused for another table; its page
/// and inputs are reset and a metadata answer for the old table is dropped.
#[gpui_kit::test]
fn active_tab_mode_reuses_active_data_tab(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({ "dataTabReuseMode": "active-tab" }));
    let items = h.table("items");
    let t2 = h.table("t2");
    h.open(items, false, false);
    let surface = h.active();
    h.settle(&surface, false);
    h.open(t2, false, false);
    h.settle(&surface, true);
    assert_eq!(h.data_tabs().len(), 1);
    let (name, columns) = h.cx.update(|_, cx| {
        let meta = surface.read(cx).table_meta().expect("meta").clone();
        (meta.table_name.clone(), meta.columns.iter().map(|c| c.name.clone()).collect::<Vec<_>>())
    });
    assert_eq!(name, "t2");
    assert_eq!(columns, ["id", "v"], "stale_metadata_for_other_table_is_dropped");
}

/// SQLite loads metadata in the background: until it lands the row identity is unknown and the
/// grid stays read-only (`tableMetaPending`).
#[gpui_kit::test]
fn meta_pending_keeps_grid_read_only(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}));
    let node = h.table("items");
    h.open(node, false, false);
    let surface = h.active();
    let (pending, editable) = h.cx.update(|_, cx| (surface.read(cx).meta_pending(), surface.read(cx).editable()));
    assert!(pending && !editable);
    h.settle(&surface, true);
    let (pending, editable) = h.cx.update(|_, cx| (surface.read(cx).meta_pending(), surface.read(cx).editable()));
    assert!(!pending && editable);
}

/// Metadata that arrives after page one (SQLite loads it in the background) must not change the
/// paging mode of the pages that follow: page two continues page one's OFFSET ordering, and only
/// the next fresh page-one load switches to keyset.
#[gpui_kit::test]
fn late_metadata_does_not_change_the_paging_mode(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}));
    let node = h.table("items");
    h.open(node, false, false);
    let surface = h.active();
    // Page one ran before the key was known: OFFSET form, no ORDER BY.
    let sql = h.cx.update(|_, cx| surface.read(cx).sql().to_owned());
    assert!(!sql.contains("ORDER BY"), "{sql}");
    h.settle(&surface, true);
    assert!(h.cx.update(|_, cx| surface.read(cx).uses_keyset()), "the key is known now");

    h.page(&surface, 100, 100, LoadIntent::Page);
    let (cursor, sql) = h.cx.update(|_, cx| {
        let s = surface.read(cx);
        (s.page_window().unwrap().request.cursor.clone(), s.sql().to_owned())
    });
    assert_eq!(cursor, PageCursor::Offset, "page two stays in page one's mode");
    assert!(sql.contains("LIMIT 100 OFFSET 100") && !sql.contains("ORDER BY"), "{sql}");

    // A fresh page-one load picks keyset up, and its later pages seek.
    h.page(&surface, 0, 100, LoadIntent::Refresh);
    h.page(&surface, 100, 100, LoadIntent::Page);
    let cursor = h.cx.update(|_, cx| surface.read(cx).page_window().unwrap().request.cursor.clone());
    assert_eq!(cursor, PageCursor::After(vec![json!(100)]));
}

/// Keyset paging over 250 keyed rows: Next seeks after the last key, Previous before the first
/// (ascending again), a jump uses OFFSET; the footer offsets and the short last page's total
/// read as with OFFSET paging.
#[gpui_kit::test]
fn keyset_pages_forward_back_and_jump(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}));
    let node = h.table("items");
    h.open(node, false, false);
    let surface = h.active();
    h.settle(&surface, true);
    // Page one again now that the key is known: ordered by the key.
    h.page(&surface, 0, 100, LoadIntent::Refresh);
    let sql = h.cx.update(|_, cx| surface.read(cx).sql().to_owned());
    assert!(sql.contains(r#"ORDER BY "id" ASC LIMIT 100"#), "{sql}");
    assert!(h.cx.update(|_, cx| surface.read(cx).uses_keyset()));

    h.page(&surface, 100, 100, LoadIntent::Page);
    let (cursor, sql) = h.cx.update(|_, cx| {
        let s = surface.read(cx);
        (s.page_window().unwrap().request.cursor.clone(), s.sql().to_owned())
    });
    assert_eq!(cursor, PageCursor::After(vec![json!(100)]));
    assert!(sql.contains(r#"WHERE ("id" > 100)"#), "{sql}");
    assert_eq!(h.ids(&surface), range(101, 200));

    h.page(&surface, 200, 100, LoadIntent::Page);
    assert_eq!(h.ids(&surface), range(201, 250));
    assert_eq!(h.cx.update(|_, cx| surface.read(cx).total_rows()), Some(250), "a short page proves the total");

    h.page(&surface, 100, 100, LoadIntent::Page);
    let cursor = h.cx.update(|_, cx| surface.read(cx).page_window().unwrap().request.cursor.clone());
    assert_eq!(cursor, PageCursor::Before(vec![json!(201)]));
    assert_eq!(h.ids(&surface), range(101, 200), "previous page comes back ascending");

    // A page-number jump uses OFFSET with the key order.
    h.page(&surface, 0, 100, LoadIntent::Page);
    h.page(&surface, 200, 100, LoadIntent::Page);
    let (cursor, sql) = h.cx.update(|_, cx| {
        let s = surface.read(cx);
        (s.page_window().unwrap().request.cursor.clone(), s.sql().to_owned())
    });
    assert_eq!(cursor, PageCursor::Offset);
    assert!(sql.contains(r#"ORDER BY "id" ASC LIMIT 100 OFFSET 200"#), "{sql}");
    assert_eq!(h.ids(&surface), range(201, 250));
    let offset = h.cx.update(|_, cx| surface.read(cx).grid().unwrap().read(cx).footer_rows_text(cx).to_string());
    assert!(!offset.is_empty());
}

/// Review A5: a Previous seek that finds fewer than a page before the first key (rows deleted
/// meanwhile) reloads page 1 by OFFSET instead of showing the first rows as page N with a total
/// derived from that short page.
#[gpui_kit::test]
fn keyset_previous_short_page_reloads_page_one(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}));
    let node = h.table("items");
    h.open(node, false, false);
    let surface = h.active();
    h.settle(&surface, true);
    h.page(&surface, 0, 100, LoadIntent::Refresh);
    h.page(&surface, 100, 100, LoadIntent::Page);
    h.page(&surface, 200, 100, LoadIntent::Page);
    assert_eq!(h.ids(&surface), range(201, 250));
    // 150 of the 200 rows before id 201 go: Previous finds only 50 rows before the first key.
    Connection::open(h.db_file()).unwrap().execute_batch("DELETE FROM items WHERE id BETWEEN 51 AND 200").unwrap();
    h.page(&surface, 100, 100, LoadIntent::Page);
    let (window, total) = h.cx.update(|_, cx| {
        let s = surface.read(cx);
        (s.page_window().cloned().expect("window"), s.total_rows())
    });
    assert_eq!(window.offset(), 0, "page 1 again");
    assert_eq!(window.request.cursor, PageCursor::Offset);
    let ids = h.ids(&surface);
    assert_eq!(ids.first(), Some(&json!(1)));
    assert_eq!(ids.len(), 100, "a full page 1: ids 1-50 and 201-250");
    assert_ne!(total, Some(150), "no total derived from the short seek (offset 100 + 50 rows)");
}

/// A table without a primary key pages with Vue's LIMIT/OFFSET SQL.
#[gpui_kit::test]
fn paging_rebuilds_sql_with_offset(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}));
    let node = h.table("logs");
    h.open(node, false, false);
    let surface = h.active();
    h.settle(&surface, true);
    assert!(!h.cx.update(|_, cx| surface.read(cx).uses_keyset()));
    h.page(&surface, 100, 100, LoadIntent::Page);
    let sql = h.cx.update(|_, cx| surface.read(cx).sql().to_owned());
    assert!(sql.ends_with("LIMIT 100 OFFSET 100;"), "{sql}");
    assert!(!sql.contains("ORDER BY"), "{sql}");
    assert_eq!(h.ids(&surface).first(), Some(&json!("l101")));
}

/// The footer's "(count total rows)" runs `buildDataGridCountSql` through `Executor::count`.
#[gpui_kit::test]
fn count_total_rows_uses_count_sql(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}));
    let node = h.table("items");
    h.open(node, false, false);
    let surface = h.active();
    h.settle(&surface, true);
    let sql = h.cx.update(|_, cx| surface.read(cx).count_sql());
    assert!(sql.starts_with("SELECT COUNT(*) AS cnt FROM ") && sql.contains("items"), "{sql}");
    let answer = Rc::new(RefCell::new(None));
    let out = answer.clone();
    let s = surface.clone();
    h.cx.update(|_, cx| {
        let task = s.update(cx, |s, cx| s.count_total_rows(cx));
        cx.spawn(async move |_| *out.borrow_mut() = Some(task.await)).detach();
    });
    wait_until(&mut h.cx, |_| answer.borrow().is_some());
    assert_eq!(answer.borrow_mut().take().unwrap(), Ok(Some(250)));
}

/// With `autoCalculateTotalRows` on, a full page is counted after it loads.
#[gpui_kit::test]
fn auto_count_setting_counts_after_load(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({ "autoCalculateTotalRows": true }));
    let node = h.table("items");
    h.open(node, false, false);
    let surface = h.active();
    h.settle(&surface, false);
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| surface.read(cx).total_rows() == Some(250)));
}

/// Refresh reloads the page on screen (same offset and size) and drops the total.
#[gpui_kit::test]
fn refresh_reloads_current_page(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}));
    let node = h.table("items");
    h.open(node, false, false);
    let surface = h.active();
    h.settle(&surface, true);
    h.page(&surface, 100, 100, LoadIntent::Page);
    let s = surface.clone();
    h.cx.update(|_, cx| s.update(cx, |s, cx| s.refresh(cx)).detach());
    h.settle(&surface, false);
    let window = h.cx.update(|_, cx| surface.read(cx).page_window().cloned()).unwrap();
    assert_eq!((window.offset(), window.limit()), (100, 100));
    assert_eq!(h.ids(&surface), range(101, 200));
}

/// The grid holds the one shared result: the surface keeps no second `Arc`.
#[gpui_kit::test]
fn data_tab_grid_holds_one_arc(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}));
    let node = h.table("items");
    h.open(node, false, false);
    let surface = h.active();
    h.settle(&surface, true);
    let count = h.cx.update(|_, cx| Arc::strong_count(surface.read(cx).grid().unwrap().read(cx).result()));
    assert_eq!(count, 1);
}

/// P2.6 Task 5: a keyless SQLite table is editable (rows are matched by all their values) and the
/// toolbar shows "No primary key" (`showKeylessEditWarning`, `DG:3116`).
#[gpui_kit::test]
fn keyless_badge_on_keyless_sqlite_table(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}));
    let node = h.table("logs");
    h.open(node, false, false);
    let surface = h.active();
    h.settle(&surface, true);
    h.cx.run_until_parked();
    let (editable, keyless) = h.cx.update(|_, cx| {
        let grid = surface.read(cx).grid().expect("grid").read(cx);
        (grid.editable(), grid.edit_state().keyless_badge())
    });
    assert!(editable && keyless);
    assert!(h.cx.debug_bounds("grid-badge-keyless").is_some());
    // A keyed table shows no badge.
    let node = h.table("items");
    h.open(node, true, false);
    let keyed = h.active();
    h.settle(&keyed, true);
    let keyless = h.cx.update(|_, cx| keyed.read(cx).grid().expect("grid").read(cx).edit_state().keyless_badge());
    assert!(!keyless);
}

/// Task 3 deferred this: applying a WHERE with pending edits discards them. Vue does not prompt;
/// the new rows fail `dataGridRowsIdentityChanged` and the overlay is dropped
/// (`useDataGridEditor.ts:183`, `DG:6119-6156`).
#[gpui_kit::test]
fn pending_edits_discarded_on_where_apply(cx: &mut TestAppContext) {
    use dbx_gpui::grid::edit::pending::RowRef;
    let mut h = harness(cx, json!({}));
    let node = h.table("items");
    h.open(node, false, false);
    let surface = h.active();
    h.settle(&surface, true);
    let grid = h.cx.update(|_, cx| surface.read(cx).grid().cloned()).expect("grid");
    h.cx.update(|_, cx| {
        grid.update(cx, |grid, cx| {
            grid.update_pending(cx, |pending| pending.set_cell(RowRef::Source(0), 1, json!("edited"), &json!("n1")))
        })
    });
    assert_eq!(h.cx.update(|_, cx| grid.read(cx).pending().count()), 1);
    let s = surface.clone();
    h.cx.update(|_, cx| s.update(cx, |s, cx| s.apply_conditions(Some("id > 10".into()), None, cx)).detach());
    h.settle(&surface, false);
    assert_eq!(h.ids(&surface).first(), Some(&json!(11)));
    assert_eq!(h.cx.update(|_, cx| grid.read(cx).pending().count()), 0);
}

// ---------------------------------------------------------------- P2.6 Task 6: commit / save

use dbx_gpui::grid::edit::pending::{PendingChanges, RowRef};
use dbx_gpui::grid::edit::save::{SaveOutcome, KEYLESS_GUARD_UNVERIFIED_ERROR};
use dbx_gpui::grid::DataGrid;

impl Harness {
    fn db_file(&self) -> std::path::PathBuf {
        self._dir.path().join("c1.db")
    }

    /// Opens `table` in a new tab, waits for its rows and metadata, and returns its grid.
    fn open_grid(&mut self, table: &str) -> (Entity<TableDataSurface>, Entity<DataGrid>) {
        let node = self.table(table);
        self.open(node, true, false);
        let surface = self.active();
        self.settle(&surface, true);
        self.cx.run_until_parked();
        let grid = self.cx.update(|_, cx| surface.read(cx).grid().cloned()).expect("grid");
        (surface, grid)
    }

    fn pending(&mut self, grid: &Entity<DataGrid>, f: impl FnOnce(&mut PendingChanges)) {
        let grid = grid.clone();
        self.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.update_pending(cx, f)));
    }

    /// Presses Save / Commit and waits for the answer (and the reload it starts).
    fn save(&mut self, surface: &Entity<TableDataSurface>, grid: &Entity<DataGrid>) -> SaveOutcome {
        let out = Rc::new(RefCell::new(None));
        let sink = out.clone();
        let grid = grid.clone();
        self.cx.update(|_, cx| {
            let task = grid.update(cx, |grid, cx| grid.commit_changes(cx));
            cx.spawn(async move |_| *sink.borrow_mut() = Some(task.await)).detach();
        });
        wait_until(&mut self.cx, |_| out.borrow().is_some());
        self.settle(surface, false);
        let outcome = out.borrow_mut().take().expect("outcome");
        outcome
    }

    /// The rows of `sql` on the SQLite file, each cell as rusqlite's `Debug` text.
    fn query(&self, sql: &str) -> Vec<Vec<String>> {
        let connection = Connection::open(self.db_file()).expect("open");
        let mut statement = connection.prepare(sql).expect("prepare");
        let width = statement.column_count();
        let rows = statement
            .query_map([], |row| {
                (0..width)
                    .map(|index| row.get::<_, rusqlite::types::Value>(index).map(|value| format!("{value:?}")))
                    .collect::<Result<Vec<_>, _>>()
            })
            .expect("query")
            .map(|row| row.expect("row"))
            .collect();
        rows
    }

    fn banner(&mut self, grid: &Entity<DataGrid>) -> Option<String> {
        self.cx.update(|_, cx| grid.read(cx).save_error().map(str::to_owned))
    }

    fn pending_count(&mut self, grid: &Entity<DataGrid>) -> usize {
        self.cx.update(|_, cx| grid.read(cx).pending().count())
    }
}

/// An edit, a deleted row and a new row commit as one save; the page reloads and nothing is
/// pending any more (`saveChanges`, R4).
#[gpui_kit::test]
fn update_insert_delete_commit(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}));
    let (surface, grid) = h.open_grid("items");
    h.pending(&grid, |pending| {
        pending.set_cell(RowRef::Source(0), 1, json!("edited"), &json!("n1"));
        pending.delete_rows(&[RowRef::Source(1)]);
        let new = pending.add_rows(1, None, 2).expect("a new row");
        pending.set_cell(new, 0, json!(999), &Value::Null);
        pending.set_cell(new, 1, json!("added"), &Value::Null);
    });
    let outcome = h.save(&surface, &grid);
    assert!(matches!(outcome, SaveOutcome::Saved { .. }), "{outcome:?}");
    assert_eq!(h.pending_count(&grid), 0);
    assert_eq!(h.banner(&grid), None);
    assert_eq!(h.query("SELECT name FROM items WHERE id = 1"), vec![vec!["Text(\"edited\")".to_string()]]);
    assert!(h.query("SELECT id FROM items WHERE id = 2").is_empty());
    assert_eq!(h.query("SELECT name FROM items WHERE id = 999"), vec![vec!["Text(\"added\")".to_string()]]);
    // The reloaded page shows the edit.
    let first = h.cx.update(|_, cx| grid.read(cx).result().rows.cell(0, 1).map(|cell| cell.to_value()));
    assert_eq!(first, Some(json!("edited")));
}

/// A composite key targets exactly the edited row.
#[gpui_kit::test]
fn composite_key_update_targets_one_row(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}));
    let (surface, grid) = h.open_grid("pairs");
    let row = h.cx.update(|_, cx| {
        let result = grid.read(cx).result().clone();
        (0..result.rows.len())
            .find(|&row| {
                result.rows.cell(row, 0).map(|c| c.to_value()) == Some(json!(1))
                    && result.rows.cell(row, 1).map(|c| c.to_value()) == Some(json!(2))
            })
            .expect("row (1, 2)") as u32
    });
    h.pending(&grid, move |pending| pending.set_cell(RowRef::Source(row), 2, json!("new"), &json!("y")));
    assert!(matches!(h.save(&surface, &grid), SaveOutcome::Saved { .. }));
    let text = |value: &str| value.to_string();
    assert_eq!(
        h.query("SELECT a, b, v FROM pairs ORDER BY a, b"),
        vec![
            vec![text("Integer(1)"), text("Integer(1)"), text("Text(\"x\")")],
            vec![text("Integer(1)"), text("Integer(2)"), text("Text(\"new\")")],
            vec![text("Integer(2)"), text("Integer(1)"), text("Text(\"z\")")],
        ]
    );
}

/// Two identical keyless rows: the guard counts 2 matches and refuses; nothing is written and
/// the change stays (`verifyKeylessGuards`).
#[gpui_kit::test]
fn keyless_guard_blocks_ambiguous_write(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}));
    let (surface, grid) = h.open_grid("dups");
    h.pending(&grid, |pending| pending.set_cell(RowRef::Source(0), 0, json!("other"), &json!("same")));
    let outcome = h.save(&surface, &grid);
    let SaveOutcome::Interrupted(Some(message)) = outcome else { panic!("{outcome:?}") };
    assert_ne!(message, KEYLESS_GUARD_UNVERIFIED_ERROR);
    assert_eq!(h.banner(&grid).as_deref(), Some(message.as_str()));
    assert_eq!(h.pending_count(&grid), 1);
    assert_eq!(h.query("SELECT count(*) FROM dups WHERE x = 'same'"), vec![vec!["Integer(2)".to_string()]]);
}

/// A new row with a primary key that exists is a validation error: the banner, nothing sent, the
/// change kept.
#[gpui_kit::test]
fn validation_error_keeps_pending_and_shows_banner(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}));
    let (surface, grid) = h.open_grid("items");
    h.pending(&grid, |pending| {
        let new = pending.add_rows(1, None, 2).expect("a new row");
        pending.set_cell(new, 0, json!(1), &Value::Null);
        pending.set_cell(new, 1, json!("dup"), &Value::Null);
    });
    let outcome = h.save(&surface, &grid);
    assert!(matches!(outcome, SaveOutcome::Interrupted(Some(_))), "{outcome:?}");
    assert!(h.banner(&grid).is_some());
    assert!(h.cx.debug_bounds("grid-save-error").is_some());
    assert_eq!(h.pending_count(&grid), 1);
    assert_eq!(h.query("SELECT count(*) FROM items"), vec![vec!["Integer(250)".to_string()]]);
}

/// A statement the database rejects (a CHECK): the banner shows the error, the change stays, and
/// the next edit clears the banner.
#[gpui_kit::test]
fn failed_save_keeps_pending_and_shows_banner(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}));
    let (surface, grid) = h.open_grid("checked");
    h.pending(&grid, |pending| pending.set_cell(RowRef::Source(0), 1, json!(-1), &json!(5)));
    let outcome = h.save(&surface, &grid);
    assert!(matches!(outcome, SaveOutcome::Interrupted(Some(_))), "{outcome:?}");
    let banner = h.banner(&grid).expect("banner");
    assert!(banner.to_lowercase().contains("check"), "{banner}");
    assert_eq!(h.pending_count(&grid), 1);
    assert_eq!(h.query("SELECT n FROM checked"), vec![vec!["Integer(5)".to_string()]]);
    h.pending(&grid, |pending| pending.set_cell(RowRef::Source(0), 1, json!(7), &json!(5)));
    assert_eq!(h.banner(&grid), None);
}

/// SQLite has a grid transaction: Rollback drops the edits and reloads the page from the database
/// (Discard, which only clears, is covered by `grid::save_tests::rollback_reloads_discard_does_not`).
#[gpui_kit::test]
fn rollback_reloads_discard_does_not(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}));
    let (surface, grid) = h.open_grid("items");
    h.pending(&grid, |pending| pending.set_cell(RowRef::Source(0), 1, json!("x"), &json!("n1")));
    let before = h.cx.update(|_, cx| Arc::downgrade(grid.read(cx).result()));
    h.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.secondary_save_action(cx)));
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| !std::ptr::eq(before.as_ptr(), Arc::as_ptr(grid.read(cx).result()))));
    h.settle(&surface, false);
    assert_eq!(h.pending_count(&grid), 0);
    assert_eq!(h.query("SELECT name FROM items WHERE id = 1"), vec![vec!["Text(\"n1\")".to_string()]]);
    let first = h.cx.update(|_, cx| grid.read(cx).result().rows.cell(0, 1).map(|cell| cell.to_value()));
    assert_eq!(first, Some(json!("n1")));
}

/// The history rows of a failed and a successful save hold SQL, never the saved password. The
/// failing save's backend error really carries the password (the CHECK constraint is named after
/// it, so SQLite answers "CHECK constraint failed: <password>"): the test fails if the error
/// reaches the banner, `error` or `details_json.error` unscrubbed (review A1/A2).
#[gpui_kit::test]
fn history_rows_after_save_hold_no_secrets(cx: &mut TestAppContext) {
    const SECRET: &str = "Pw-S3cret-Dbx";
    let mut h = harness(cx, json!({}));
    Connection::open(h.db_file())
        .unwrap()
        .execute_batch(&format!(
            "CREATE TABLE guarded(id integer primary key, n integer CONSTRAINT \"{SECRET}\" CHECK (n > 0)); \
             INSERT INTO guarded VALUES (1, 5);"
        ))
        .unwrap();
    let services = h.cx.update(|_, cx| cx.global::<services::Services>().clone());
    let mut config = sqlite("c1", &h.db_file());
    config.password = SECRET.into();
    block(services.connections().upsert(config)).expect("save connection");
    let (surface, grid) = h.open_grid("guarded");
    h.pending(&grid, |pending| pending.set_cell(RowRef::Source(0), 1, json!(-1), &json!(5)));
    assert!(matches!(h.save(&surface, &grid), SaveOutcome::Interrupted(Some(_))));
    let banner = h.banner(&grid).expect("banner");
    assert!(banner.contains("CHECK constraint failed"), "the backend error is shown: {banner}");
    assert!(!banner.contains(SECRET), "{banner}");
    h.pending(&grid, |pending| pending.set_cell(RowRef::Source(0), 1, json!(9), &json!(5)));
    assert!(matches!(h.save(&surface, &grid), SaveOutcome::Saved { .. }));
    let rows = block(services.storage.load_history_entries(50, 0, Some("data_change".into()))).expect("history");
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(rows.iter().any(|row| row.success) && rows.iter().any(|row| !row.success));
    let failed = rows.iter().find(|row| !row.success).expect("failed row");
    let error = failed.error.as_deref().expect("error");
    assert!(error.contains("CHECK constraint failed") && error.contains("***"), "{error}");
    let details: Value = serde_json::from_str(failed.details_json.as_deref().expect("details")).expect("json");
    let details_error = details["error"].as_str().expect("details error");
    assert!(details_error.contains("CHECK constraint failed") && details_error.contains("***"), "{details_error}");
    for row in &rows {
        let text = format!("{row:?}");
        assert!(!text.contains(SECRET), "{text}");
        // `tableHistoryTarget` is `schema.table`; a SQLite table sits in `main`.
        assert_eq!(row.target, "main.guarded");
        assert_eq!(row.operation, "UPDATE");
    }
}

// ---------------------------------------------------------------- P2.6 Task 8: filters

mod filters {
    use super::*;
    use dbx_core::data_grid_sql::{build_data_grid_context_filter_condition, DataGridContextFilterConditionOptions};
    use dbx_gpui::grid::filter::column_where::{values_filter_condition, values_filter_options};
    use dbx_gpui::grid::filter::persistence::FilterMemory;
    use dbx_gpui::grid::filter::rules::{Conjunction, FilterMode};
    use dbx_gpui::grid::{GridMenuAction, SortDir, SortMode};
    use gpui_kit::Bounds;

    impl Harness {
        fn grid_rule(
            &mut self,
            grid: &Entity<DataGrid>,
            index: usize,
            patch: impl FnOnce(&mut dbx_gpui::grid::filter::rules::FilterRule),
        ) {
            let grid = grid.clone();
            self.cx.update(|_, cx| {
                grid.update(cx, |grid, cx| {
                    grid.ensure_filter_rule();
                    while grid.filter_rules().len() <= index {
                        grid.add_filter_rule(cx);
                    }
                    let id = grid.filter_rules()[index].id.clone();
                    grid.update_filter_rule(&id, patch, cx);
                })
            });
        }

        fn apply_structured(&mut self, surface: &Entity<TableDataSurface>, grid: &Entity<DataGrid>) {
            let grid = grid.clone();
            self.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.apply_structured_filters(cx)));
            self.settle(surface, false);
        }

        fn where_input(&mut self, surface: &Entity<TableDataSurface>) -> Option<String> {
            self.cx.update(|_, cx| surface.read(cx).where_input().map(str::to_owned))
        }

        /// The grid of a freshly opened `items` tab, with its filter setup handed over (it is
        /// pushed by the tab's render).
        fn filter_grid(&mut self) -> (Entity<TableDataSurface>, Entity<DataGrid>) {
            let (surface, grid) = self.open_grid("items");
            self.cx.run_until_parked();
            let ready =
                self.cx.update(|_, cx| grid.read(cx).filter_setup().is_some() && grid.read(cx).can_use_where_search());
            assert!(ready, "the tab hands its table to the grid when it draws");
            (surface, grid)
        }
    }

    fn name_like(rule: &mut dbx_gpui::grid::filter::rules::FilterRule, text: &str) {
        rule.column = "name".into();
        rule.mode = FilterMode::Like;
        rule.raw_value = text.into();
    }

    /// Apply goes to page one with a WHERE built by core, and drops pending edits (Vue replaces the
    /// rows; `dataGridRowsIdentityChanged`).
    #[gpui_kit::test]
    fn apply_filters_rebuilds_where_page_one(cx: &mut TestAppContext) {
        let mut h = harness(cx, json!({}));
        let (surface, grid) = h.filter_grid();
        // Page two, with an edit pending.
        h.page(&surface, 100, 100, LoadIntent::Page);
        h.pending(&grid, |pending| {
            pending.set_cell(RowRef::Source(0), 1, json!("edited"), &json!("n101"));
        });
        assert_eq!(h.cx.update(|_, cx| grid.read(cx).pending().count()), 1);

        h.grid_rule(&grid, 0, |rule| name_like(rule, "n1"));
        h.apply_structured(&surface, &grid);

        let where_input = h.where_input(&surface).expect("a WHERE");
        assert!(where_input.contains("LIKE"), "{where_input}");
        let ids = h.ids(&surface);
        assert_eq!(&ids[..3], &[json!(1), json!(10), json!(11)], "page one of the filtered rows");
        assert_eq!(h.cx.update(|_, cx| grid.read(cx).pending().count()), 0, "pending edits go with the page");
        // The builder closed and the filter is on: the badge counts the rule.
        assert_eq!(h.cx.update(|_, cx| grid.read(cx).filter_button_count()), 1);
        assert!(h.cx.update(|_, cx| grid.read(cx).filter_button_active()));
    }

    /// Apply only: the one rule is enabled, the others disabled, and only it filters.
    #[gpui_kit::test]
    fn apply_only_applies_one_rule(cx: &mut TestAppContext) {
        let mut h = harness(cx, json!({}));
        let (surface, grid) = h.filter_grid();
        h.grid_rule(&grid, 0, |rule| name_like(rule, "n2"));
        h.grid_rule(&grid, 1, |rule| {
            rule.column = "id".into();
            rule.mode = FilterMode::LessThan;
            rule.raw_value = "5".into();
            rule.conjunction = Conjunction::And;
        });
        let second = h.cx.update(|_, cx| grid.read(cx).filter_rules()[1].id.clone());
        let g = grid.clone();
        h.cx.update(|_, cx| g.update(cx, |grid, cx| grid.apply_only_structured_filter(&second, cx)));
        h.settle(&surface, false);
        assert_eq!(h.ids(&surface), range(1, 4));
        let disabled: Vec<bool> =
            h.cx.update(|_, cx| grid.read(cx).filter_rules().iter().map(|rule| rule.disabled).collect());
        assert_eq!(disabled, [true, false]);
    }

    /// The rules are remembered per tab and scope (`dbx-data-grid-structured-filters`).
    #[gpui_kit::test]
    fn filters_restore_on_reopen(cx: &mut TestAppContext) {
        let mut h = harness(cx, json!({}));
        let (surface, grid) = h.filter_grid();
        h.grid_rule(&grid, 0, |rule| name_like(rule, "n3"));
        h.apply_structured(&surface, &grid);
        let applied = h.cx.update(|_, cx| grid.read(cx).applied_structured_where().to_owned());
        assert!(applied.contains("LIKE"), "{applied}");

        // As if the app restarted: the memory is gone, the settings row stays; the grid is handed
        // the table again and loads what it remembered.
        let setup = h.cx.update(|_, cx| grid.read(cx).filter_setup().cloned()).expect("setup");
        let g = grid.clone();
        h.cx.update(|_, cx| {
            g.update(cx, |grid, cx| {
                grid.drop_filter_memory();
                grid.set_filter_setup(None, cx);
                grid.reset_structured_filters(cx);
                grid.set_filter_setup(Some(setup), cx);
            })
        });
        h.settle(&surface, false);
        let (rules, restored) = h.cx.update(|_, cx| {
            let grid = grid.read(cx);
            (grid.filter_rules().to_vec(), grid.applied_structured_where().to_owned())
        });
        assert_eq!(rules.len(), 1);
        assert_eq!((rules[0].column.as_str(), rules[0].raw_value.as_str()), ("name", "n3"));
        assert_eq!(restored, applied);
        // A memory of its own proves the row is what survived.
        let _ = FilterMemory::default();
    }

    /// The in-grid value filter is an index list over the loaded rows, composed with the local sort.
    #[gpui_kit::test]
    fn local_value_filter_is_index_list(cx: &mut TestAppContext) {
        let mut h = harness(cx, json!({}));
        let (_surface, grid) = h.filter_grid();
        let before = h.cx.update(|_, cx| (grid.read(cx).result().clone(), Arc::strong_count(grid.read(cx).result())));
        // Sort the page by id, descending, then keep n3 and n7.
        h.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.apply_sort(0, Some(SortDir::Desc), SortMode::Local, cx)));
        h.cx.update(|window, cx| {
            grid.update(cx, |grid, cx| {
                grid.open_local_filter(1, false, Bounds::default(), window, cx);
                grid.toggle_all_local_filter_options(cx);
                grid.toggle_local_filter_value("str:n3", cx);
                grid.toggle_local_filter_value("str:n7", cx);
                grid.apply_local_filter(cx);
            })
        });
        h.cx.run_until_parked();
        let (rows, order, same_rows, count) = h.cx.update(|_, cx| {
            let grid = grid.read(cx);
            (
                grid.display_rows(),
                grid.row_order().map(|order| order.to_vec()),
                Arc::ptr_eq(grid.result(), &before.0),
                Arc::strong_count(grid.result()),
            )
        });
        assert_eq!(rows, 2);
        // Result rows 6 (id 7) and 2 (id 3): the descending sort is kept under the filter.
        assert_eq!(order, Some(vec![6, 2]));
        assert!(same_rows, "no row copy: the same result");
        assert_eq!(count, before.1, "no extra owner of the rows");
        assert_eq!(h.cx.update(|_, cx| grid.read(cx).local_filter_count()), 1);

        // Clearing the column brings every row back.
        h.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.clear_local_filter(Some(1), true, cx)));
        assert_eq!(h.cx.update(|_, cx| grid.read(cx).display_rows()), 200);
    }

    /// The popover is 360 px wide unless the saved width says otherwise.
    #[gpui_kit::test]
    fn popover_width_360(cx: &mut TestAppContext) {
        let mut h = harness(cx, json!({}));
        let (_surface, grid) = h.filter_grid();
        h.cx.update(|window, cx| {
            grid.update(cx, |grid, cx| grid.open_local_filter(1, false, Bounds::default(), window, cx))
        });
        h.cx.run_until_parked();
        assert_eq!(h.cx.update(|_, cx| grid.read(cx).column_filter_width(cx)), 360.);
        let popover = h.cx.debug_bounds("grid-column-filter").expect("the popover");
        assert_eq!(f32::from(popover.size.width), 360.);
    }

    /// The Database value filter lists the table's distinct values and its condition is core's
    /// (`build_data_grid_column_values_filter_condition`), in the WHERE input.
    #[gpui_kit::test]
    fn database_value_filter_uses_core_condition(cx: &mut TestAppContext) {
        let mut h = harness(cx, json!({}));
        let (surface, grid) = h.filter_grid();
        assert!(h.cx.update(|_, cx| grid.read(cx).can_use_server_column_filter()));
        h.cx.update(|window, cx| {
            grid.update(cx, |grid, cx| grid.open_local_filter(1, true, Bounds::default(), window, cx))
        });
        let g = grid.clone();
        wait_until(&mut h.cx, |cx| {
            cx.update(|_, cx| {
                g.read(cx).column_filter().is_some_and(|popover| !popover.loading && !popover.server_options.is_empty())
            })
        });
        let options = h.cx.update(|_, cx| grid.read(cx).column_filter().expect("popover").server_options.len());
        assert_eq!(options, 250, "one option per distinct name");

        h.cx.update(|_, cx| {
            grid.update(cx, |grid, cx| {
                grid.toggle_all_local_filter_options(cx);
                grid.toggle_local_filter_value("str:n5", cx);
                grid.toggle_local_filter_value("str:n6", cx);
                grid.apply_local_filter(cx);
            })
        });
        h.settle(&surface, false);

        let data_type = h.cx.update(|_, cx| surface.read(cx).table_meta().expect("meta").columns[1].data_type.clone());
        let want = values_filter_condition(values_filter_options(
            Some(dbx_core::models::connection::DatabaseType::Sqlite),
            None,
            "name",
            Some(&data_type),
            vec![json!("n5"), json!("n6")],
        ))
        .expect("core builds it");
        assert_eq!(h.where_input(&surface), Some(want.clone()));
        assert_eq!(h.ids(&surface), vec![json!(5), json!(6)]);
        // It counts on the filter button, and Clear brings the table back.
        assert_eq!(h.cx.update(|_, cx| grid.read(cx).filter_button_count()), 1);
        let g = grid.clone();
        h.cx.update(|_, cx| g.update(cx, |grid, cx| grid.clear_local_filter(Some(1), true, cx)));
        h.settle(&surface, false);
        assert_eq!(h.where_input(&surface), None);
        assert_eq!(h.ids(&surface).len(), 200);
    }

    /// The cell Filter submenu: the cell's value becomes core's condition, joined to the typed WHERE.
    #[gpui_kit::test]
    fn cell_filter_applies_condition_to_where(cx: &mut TestAppContext) {
        let mut h = harness(cx, json!({}));
        let (surface, grid) = h.filter_grid();
        let entries = h.cx.update(|_, cx| grid.read(cx).cell_menu_entries(1));
        let filter = entries.iter().find(|entry| entry.key == "grid.filter").expect("the Filter row");
        assert_eq!(filter.children.len(), 9);
        // Right click on the cell of id 5.
        h.cx.update(|_, cx| grid.update(cx, |grid, _| grid.capture_context_filter_target(1, 4)));
        h.cx.update(|_, cx| {
            grid.update(cx, |grid, cx| grid.run_header_action(GridMenuAction::FilterBy(FilterMode::Equals), cx))
        });
        h.settle(&surface, false);
        let info = h.cx.update(|_, cx| surface.read(cx).table_meta().expect("meta").columns[1].clone());
        let want = build_data_grid_context_filter_condition(DataGridContextFilterConditionOptions {
            database_type: Some(dbx_core::models::connection::DatabaseType::Sqlite),
            identifier_quote: None,
            column_name: "name".into(),
            mode: FilterMode::Equals.core(),
            value: json!("n5"),
            values: Vec::new(),
            end_value: None,
            column_info: Some(dbx_core::data_grid_sql::DataGridColumnInfo {
                name: info.name.clone(),
                data_type: info.data_type.clone(),
                is_nullable: info.is_nullable,
                is_primary_key: info.is_primary_key,
                column_default: info.column_default.clone(),
                extra: info.extra.clone(),
            }),
        })
        .expect("core builds it");
        assert_eq!(h.where_input(&surface), Some(want));
        assert_eq!(h.ids(&surface), vec![json!(5)]);

        // Clear Filter resets everything.
        h.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.run_header_action(GridMenuAction::ClearFilter, cx)));
        h.settle(&surface, false);
        assert_eq!(h.where_input(&surface), None);
        assert_eq!(h.ids(&surface).len(), 200);
    }

    /// The badge counts the complete rules, the in-grid value filters and the database value
    /// filters; Clear Filter resets them all.
    #[gpui_kit::test]
    fn filter_badge_counts_rules_and_clear_filter_resets_all(cx: &mut TestAppContext) {
        let mut h = harness(cx, json!({}));
        let (surface, grid) = h.filter_grid();
        assert!(h.cx.debug_bounds("grid-filter-badge").is_none(), "nothing counted yet");
        h.grid_rule(&grid, 0, |rule| name_like(rule, "n9"));
        // A second rule without a value does not count.
        h.grid_rule(&grid, 1, |rule| rule.column = "id".into());
        h.cx.update(|window, cx| {
            grid.update(cx, |grid, cx| {
                grid.open_local_filter(1, false, Bounds::default(), window, cx);
                grid.toggle_all_local_filter_options(cx);
                grid.toggle_local_filter_value("str:n1", cx);
                grid.apply_local_filter(cx);
            })
        });
        h.cx.run_until_parked();
        assert_eq!(h.cx.update(|_, cx| grid.read(cx).filter_button_count()), 2, "one rule and one value filter");
        assert!(h.cx.debug_bounds("grid-filter-badge").is_some());

        h.apply_structured(&surface, &grid);
        h.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.clear_all_filters(cx)));
        h.settle(&surface, false);
        let (rules, applied, local, server) = h.cx.update(|_, cx| {
            let grid = grid.read(cx);
            (
                grid.filter_rules().to_vec(),
                grid.applied_structured_where().to_owned(),
                grid.local_filter_count(),
                grid.server_column_filters().len(),
            )
        });
        assert_eq!(rules.len(), 1);
        assert!(rules[0].column.is_empty() && rules[0].raw_value.is_empty());
        assert_eq!((applied.as_str(), local, server), ("", 0, 0));
        assert_eq!(h.where_input(&surface), None);
        assert_eq!(h.ids(&surface).len(), 200);
        assert_eq!(h.cx.update(|_, cx| grid.read(cx).filter_button_count()), 0);
    }
}
