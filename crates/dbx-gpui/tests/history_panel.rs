//! The History panel (P2.7 Task 8) over real storage: a workspace over temp services and SQLite
//! files, history rows written through `Storage::save_history_entry` and P2.4's `Executor`. No
//! network. The native rollback confirm is answered through the test platform's prompt queue.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use dbx_core::history::{HistoryEntry, HistorySearchRequest};
use dbx_core::models::connection::ConnectionConfig;
use dbx_core::storage::Storage;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::panels::history::model::KindChip;
use dbx_gpui::panels::history::{notify_saved, HistoryPanel};
use dbx_gpui::panels::host::RightPanel;
use dbx_gpui::query::QuerySurface;
use dbx_gpui::services;
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::settings::SettingsStore;
use dbx_gpui::workspace::Workspace;
use gpui_kit::{px, size, AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext};
use rusqlite::Connection;
use serde_json::json;
use tempfile::TempDir;

struct Harness {
    workspace: Entity<Workspace>,
    panel: Entity<HistoryPanel>,
    cx: VisualTestContext,
    storage: Storage,
    dir: TempDir,
    /// The key of the SQLite files (a SQLite connection's password is its cipher key).
    key: String,
}

/// dbx-core opens an encrypted SQLite file as SQLCipher 4 first (`cipher_attempts`): the same setup here
/// (the `cipher` and `legacy` pragmas are ignored by a plain SQLCipher build).
fn unlock(connection: &Connection, key: &str) {
    let _ = connection.pragma_update(None, "cipher", "sqlcipher");
    let _ = connection.pragma_update(None, "legacy", 4);
    connection.pragma_update(None, "key", key).unwrap();
}

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

fn sqlite(id: &str, name: &str, file: &Path, read_only: bool, password: &str) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": id, "name": name, "db_type": "sqlite", "host": file.to_string_lossy(), "port": 0,
        "username": "", "password": password, "read_only": read_only,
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

/// A workspace with SQLite connections `c1` ("Alpha") and `c2` ("Beta") saved; `c1.db` holds
/// `t(x)` with the rows 1 and 2. `read_only` makes `c1` read-only.
fn harness(cx: &mut TestAppContext, read_only: bool) -> Harness {
    harness_with_password(cx, read_only, "")
}

/// [`harness`] with `password` on both connections (the secrets scan below).
fn harness_with_password(cx: &mut TestAppContext, read_only: bool, password: &str) -> Harness {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().expect("temp dir");
    let services = services::open(AppPaths::at(dir.path().join("data"))).expect("services");
    for (id, name) in [("c1", "Alpha"), ("c2", "Beta")] {
        let file = dir.path().join(format!("{id}.db"));
        let connection = Connection::open(&file).unwrap();
        // A SQLite connection's password is the cipher key of its file.
        if !password.is_empty() {
            unlock(&connection, password);
        }
        connection.execute_batch("CREATE TABLE t (x INTEGER); INSERT INTO t VALUES (1), (2);").unwrap();
        drop(connection);
        block(services.connections().upsert(sqlite(id, name, &file, read_only && id == "c1", password)))
            .expect("save connection");
    }
    let storage = services.storage.clone();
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
    let panel = cx.update(|_, cx| workspace.read(cx).history_panel().clone());
    Harness { workspace, panel, cx, storage, dir, key: password.to_string() }
}

fn entry(id: &str, connection: (&str, &str), database: &str, sql: &str, at: &str) -> HistoryEntry {
    HistoryEntry {
        id: id.into(),
        connection_id: connection.0.into(),
        connection_name: connection.1.into(),
        database: database.into(),
        sql: sql.into(),
        executed_at: at.into(),
        execution_time_ms: 12,
        success: true,
        error: None,
        activity_kind: "query".into(),
        operation: "SELECT".into(),
        target: String::new(),
        affected_rows: None,
        rollback_sql: None,
        details_json: None,
    }
}

const ALPHA: (&str, &str) = ("c1", "Alpha");
const BETA: (&str, &str) = ("c2", "Beta");

impl Harness {
    fn seed(&self, rows: &[HistoryEntry]) {
        for row in rows {
            block(self.storage.save_history_entry(row)).expect("save history row");
        }
    }

    fn stored(&self) -> Vec<HistoryEntry> {
        block(self.storage.search_history_entries(HistorySearchRequest { limit: 200, ..Default::default() }))
            .expect("search")
            .entries
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.cx.run_until_parked();
    }

    fn has(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    fn wait_loaded(&mut self) {
        let panel = self.panel.clone();
        wait_until(&mut self.cx, |cx| {
            cx.update(|_, cx| {
                let store = panel.read(cx).store();
                !store.loading && !store.loading_more
            })
        });
    }

    /// The toolbar's History toggle, then the first page.
    fn open(&mut self) {
        self.click("toolbar-history");
        self.wait_loaded();
    }

    /// Lets the 250 ms debounce fire, then waits for the answer.
    fn debounce(&mut self) {
        self.cx.executor().advance_clock(Duration::from_millis(300));
        self.cx.run_until_parked();
        self.wait_loaded();
    }

    fn ids(&mut self) -> Vec<String> {
        let panel = self.panel.clone();
        self.cx.update(|_, cx| panel.read(cx).store().entries.iter().map(|entry| entry.id.clone()).collect())
    }

    /// Types as a user does: `set_value` is silent (no `Change`), so clear, focus and type.
    fn type_into(&mut self, input: Entity<gpui_kit::component::input::InputState>, text: &str) {
        self.cx.update(|window, cx| {
            input.update(cx, |input, cx| {
                input.set_value("", window, cx);
                input.focus(window, cx);
            })
        });
        self.cx.simulate_input(text);
        self.cx.run_until_parked();
    }

    /// The chip row (288 px panel) scrolls sideways: wheel it (negative `dx` shows the last chips).
    fn scroll_chips(&mut self, dx: f32) {
        let row = self.cx.debug_bounds("history-chips").expect("chip row");
        self.cx.simulate_event(gpui_kit::ScrollWheelEvent {
            position: row.center(),
            delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(dx), px(0.))),
            touch_phase: gpui_kit::TouchPhase::Moved,
            ..Default::default()
        });
        self.cx.run_until_parked();
    }

    fn surfaces(&mut self) -> Vec<Entity<QuerySurface>> {
        self.cx.update(|_, cx| self.workspace.read(cx).query_surfaces(cx))
    }

    fn sql(&mut self, surface: &Entity<QuerySurface>) -> String {
        self.cx.update(|_, cx| surface.read(cx).editor().read(cx).text(cx))
    }

    fn new_query(&mut self) {
        let workspace = self.workspace.clone();
        self.cx.update(|window, cx| workspace.update(cx, |workspace, cx| workspace.new_query(window, cx)));
        self.cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn lists_runs_newest_first_with_row_layout(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    h.seed(&[
        entry("h1", ALPHA, "main", "select 1", "2026-11-07T08:00:00.000Z"),
        entry("h2", ALPHA, "main", "select 2", "2026-11-07T09:00:00.000Z"),
        entry("h3", BETA, "main", "select 3", "2026-11-07T10:00:00.000Z"),
    ]);
    h.open();
    assert_eq!(h.ids(), ["h3", "h2", "h1"]);
    // `QueryHistory.vue:446`, `:602-609`: header h-9, rows h-[72px], the kind badge h-5 w-9.
    assert_eq!(h.cx.debug_bounds("history-header").unwrap().size.height, px(36.));
    assert_eq!(h.cx.debug_bounds("history-row-0").unwrap().size.height, px(72.));
    let badge = h.cx.debug_bounds("history-kind-0").unwrap();
    assert_eq!((badge.size.width, badge.size.height), (px(36.), px(20.)));
    assert!(h.has("history-total"));
}

#[gpui_kit::test]
fn chips_filter_kind_and_failed(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let mut insert = entry("d", ALPHA, "main", "insert into t values (3)", "2026-11-07T09:00:00.000Z");
    insert.activity_kind = "data_change".into();
    let mut create = entry("s", ALPHA, "main", "create table u (a int)", "2026-11-07T08:00:00.000Z");
    create.activity_kind = "schema_change".into();
    let mut failed = entry("f", ALPHA, "main", "select * from nope", "2026-11-07T07:00:00.000Z");
    failed.success = false;
    failed.error = Some("no such table".into());
    h.seed(&[entry("q", ALPHA, "main", "select 1", "2026-11-07T10:00:00.000Z"), insert, create, failed]);
    h.open();
    assert_eq!(h.ids().len(), 4);
    h.click("history-chip-data_change");
    h.debounce();
    assert_eq!(h.ids(), ["d"]);
    h.scroll_chips(-400.);
    h.click("history-chip-schema_change");
    h.debounce();
    assert_eq!(h.ids(), ["s"]);
    // `failed` sends `success = false`.
    h.scroll_chips(-400.);
    h.click("history-chip-failed");
    h.debounce();
    assert_eq!(h.ids(), ["f"]);
    h.scroll_chips(400.);
    h.click("history-chip-all");
    h.debounce();
    assert_eq!(h.ids().len(), 4);
    let panel = h.panel.clone();
    assert_eq!(h.cx.update(|_, cx| panel.read(cx).filters().chip), KindChip::All);
}

#[gpui_kit::test]
fn search_debounces_250ms_and_matches_target_and_connection(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let mut with_target = entry("t1", ALPHA, "main", "update accounts set a = 1", "2026-11-07T09:00:00.000Z");
    with_target.target = "users".into();
    h.seed(&[with_target, entry("b1", BETA, "main", "select 2", "2026-11-07T08:00:00.000Z")]);
    h.open();
    assert_eq!(h.ids().len(), 2);
    let input = h.cx.update(|_, cx| h.panel.read(cx).search_input().clone());
    h.type_into(input.clone(), "beta");
    // Nothing is sent before the 250 ms are over.
    h.cx.executor().advance_clock(Duration::from_millis(100));
    h.cx.run_until_parked();
    assert_eq!(h.ids().len(), 2, "still the unfiltered page");
    h.debounce();
    assert_eq!(h.ids(), ["b1"], "the connection name matches");
    h.type_into(input, "users");
    h.debounce();
    assert_eq!(h.ids(), ["t1"], "the target matches");
}

#[gpui_kit::test]
fn time_range_validation_and_apply(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    h.seed(&[
        entry("d7", ALPHA, "main", "select 7", "2026-11-07T12:00:00.000Z"),
        entry("d8", ALPHA, "main", "select 8", "2026-11-08T12:00:00.000Z"),
    ]);
    h.open();
    h.click("history-date-trigger");
    let (start, end) = h.cx.update(|_, cx| {
        let (start, end) = h.panel.read(cx).date_inputs();
        (start.clone(), end.clone())
    });
    h.type_into(start.clone(), "2026/11/08");
    h.type_into(end.clone(), "2026/11/01");
    // Start after end: the error shows and Apply does nothing.
    assert!(h.has("history-date-invalid"));
    h.click("history-date-apply");
    let panel = h.panel.clone();
    assert!(h.cx.update(|_, cx| !panel.read(cx).filters().has_date()));
    h.type_into(end, "2026/11/08");
    assert!(!h.has("history-date-invalid"));
    h.click("history-date-apply");
    assert!(h.cx.update(|_, cx| panel.read(cx).filters().has_date()));
    assert!(!h.has("history-date-popover"), "Apply closes the popover");
    assert!(h.has("history-date-chip"));
    h.debounce();
    assert_eq!(h.ids(), ["d8"]);
    // Clear on the chip lifts the range.
    h.click("history-date-chip-clear");
    h.debounce();
    assert_eq!(h.ids().len(), 2);
}

#[gpui_kit::test]
fn scope_popover_tristate_and_reset(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    h.seed(&[
        entry("a1", ALPHA, "app", "select 1", "2026-11-07T08:00:00.000Z"),
        entry("a2", ALPHA, "log", "select 2", "2026-11-07T09:00:00.000Z"),
        entry("b1", BETA, "app", "select 3", "2026-11-07T10:00:00.000Z"),
    ]);
    h.open();
    let panel = h.panel.clone();
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| panel.read(cx).store().connection_options.len() == 2));
    h.click("history-scope-trigger");
    let options = h.cx.update(|_, cx| panel.read(cx).store().connection_options.clone());
    let alpha = options.iter().position(|option| option.connection_name == "Alpha").expect("Alpha option");
    let connection_row: &'static str = Box::leak(format!("history-scope-connection-{alpha}").into_boxed_str());
    h.click(connection_row);
    h.cx.update(|_, cx| assert_eq!(panel.read(cx).filters().connections.len(), 1));
    // Its databases are now the only ones listed; picking one narrows the connection (a minus).
    h.click("history-scope-database-0");
    h.cx.update(|_, cx| {
        let filters = panel.read(cx).filters();
        assert_eq!(filters.databases.len(), 1);
        assert!(filters.is_connection_narrowed(&filters.connections[0]));
        assert_eq!(filters.whole_connection_count(), 0);
    });
    h.debounce();
    assert_eq!(h.ids().len(), 1);
    h.click("history-scope-reset");
    h.cx.update(|_, cx| assert!(!panel.read(cx).filters().has_scope()));
    h.debounce();
    assert_eq!(h.ids().len(), 3);
}

#[gpui_kit::test]
fn load_more_uses_cursor(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let rows: Vec<HistoryEntry> = (0..120)
        .map(|i| {
            entry(
                &format!("r{i:03}"),
                ALPHA,
                "main",
                &format!("select {i}"),
                &format!("2026-11-07T{:02}:{:02}:00.000Z", i / 60, i % 60),
            )
        })
        .collect();
    h.seed(&rows);
    h.open();
    assert_eq!(h.ids().len(), 100);
    assert_eq!(h.ids()[0], "r119", "newest first");
    assert!(h.has("history-load-more"));
    h.click("history-load-more");
    h.wait_loaded();
    let ids = h.ids();
    assert_eq!(ids.len(), 120);
    assert_eq!(ids[119], "r000");
    assert!(!h.has("history-load-more"), "no cursor left");
}

#[gpui_kit::test]
fn empty_and_filtered_empty_texts(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    h.open();
    assert!(h.has("history-empty"));
    let panel = h.panel.clone();
    assert!(h.cx.update(|_, cx| !panel.read(cx).filters().is_filtered()));
    let input = h.cx.update(|_, cx| panel.read(cx).search_input().clone());
    h.type_into(input, "nothing like this");
    // `history.emptyFiltered` replaces `history.empty` once a filter is set.
    assert!(h.cx.update(|_, cx| panel.read(cx).filters().is_filtered()));
    h.debounce();
    assert!(h.has("history-empty"));
}

#[gpui_kit::test]
fn details_dialog_rows_and_copy(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let mut row = entry("h1", ALPHA, "main", "delete from t\nwhere x = 1", "2026-11-07T08:00:00.000Z");
    row.rollback_sql = Some("insert into t values (1)".into());
    h.seed(&[row.clone()]);
    h.open();
    h.click("history-row-0");
    assert!(h.has("history-details"));
    // Kind, operation, connection, database, target, time, duration, affected rows, rollback, status.
    assert!(h.has("history-details-row-9") && !h.has("history-details-row-10"));
    assert!(h.has("history-details-sql") && h.has("history-rollback-sql"));
    h.click("history-copy-sql");
    let copied = h.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(copied.as_deref(), Some(row.sql.as_str()));
    h.click("history-copy-rollback");
    let copied = h.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(copied.as_deref(), row.rollback_sql.as_deref());
    // Footer: Analyze with AI (disabled), Restore, Rollback.
    assert!(h.has("history-details-analyze") && h.has("history-details-restore") && h.has("history-details-rollback"));
}

#[gpui_kit::test]
fn analyze_with_ai_disabled(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    h.seed(&[entry("h1", ALPHA, "main", "select 1", "2026-11-07T08:00:00.000Z")]);
    h.open();
    h.click("history-row-0");
    h.click("history-details-analyze");
    // The AI phase owns it: the dialog stays as it was.
    assert!(h.has("history-details"));
}

#[gpui_kit::test]
fn restore_replaces_active_query_sql(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    h.seed(&[entry("h1", ALPHA, "main", "select 'restored'", "2026-11-07T08:00:00.000Z")]);
    h.new_query();
    let surface = h.surfaces().remove(0);
    h.open();
    h.click("history-row-0");
    h.click("history-details-restore");
    assert_eq!(h.sql(&surface), "select 'restored'");
    assert_eq!(h.surfaces().len(), 1, "the active query tab is reused");
    assert!(!h.has("history-details"), "restore closes the dialog");
}

#[gpui_kit::test]
fn restore_without_query_tab_opens_tab(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    h.seed(&[entry("h1", ALPHA, "main", "select 'restored'", "2026-11-07T08:00:00.000Z")]);
    assert!(h.surfaces().is_empty());
    h.open();
    h.click("history-row-0");
    h.click("history-details-restore");
    let surfaces = h.surfaces();
    assert_eq!(surfaces.len(), 1);
    let target = h.cx.update(|_, cx| surfaces[0].read(cx).target().clone());
    assert_eq!((target.connection_id.as_str(), target.database.as_str()), ("c1", "main"));
    assert_eq!(h.sql(&surfaces[0]), "select 'restored'");
}

#[gpui_kit::test]
fn delete_and_clear_confirm(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    h.seed(&[
        entry("h1", ALPHA, "main", "select 1", "2026-11-07T08:00:00.000Z"),
        entry("h2", ALPHA, "main", "select 2", "2026-11-07T09:00:00.000Z"),
    ]);
    h.open();
    // The menu's Delete asks first; Cancel keeps the row.
    let panel = h.panel.clone();
    h.cx.update(|window, cx| panel.update(cx, |panel, cx| panel.confirm_delete("h2".into(), window, cx)));
    h.cx.run_until_parked();
    assert!(h.has("history-confirm"));
    h.click("history-confirm-cancel");
    assert_eq!(h.stored().len(), 2);
    h.cx.update(|window, cx| panel.update(cx, |panel, cx| panel.confirm_delete("h2".into(), window, cx)));
    h.cx.run_until_parked();
    h.click("history-confirm-ok");
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| panel.read(cx).store().entries.len() == 1));
    assert_eq!(h.stored().iter().map(|row| row.id.as_str()).collect::<Vec<_>>(), ["h1"]);
    // The trash button clears everything after its confirm.
    h.click("history-clear");
    h.click("history-confirm-ok");
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| panel.read(cx).store().entries.is_empty()));
    assert!(h.stored().is_empty());
    assert!(h.has("history-empty"));
    assert!(!h.has("history-clear"), "nothing left to clear");
}

#[gpui_kit::test]
fn run_refreshes_open_panel(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    h.open();
    assert!(h.ids().is_empty());
    // A row saved while the panel is open (`historyStore.add`) re-queries it.
    let row = entry("late", BETA, "main", "select 'late'", "2026-11-07T11:00:00.000Z");
    h.seed(&[row.clone()]);
    h.cx.update(|_, cx| notify_saved(&row, cx));
    let panel = h.panel.clone();
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| panel.read(cx).store().entries.len() == 1));
    assert_eq!(h.ids(), ["late"]);
    // The connection options learned it as well.
    assert!(h.cx.update(|_, cx| panel.read(cx).store().connection_options.iter().any(|o| o.connection_name == "Beta")));
    // A closed panel does not query.
    h.click("history-close");
    h.seed(&[entry("later", BETA, "main", "select 1", "2026-11-07T12:00:00.000Z")]);
    h.cx.update(|_, cx| notify_saved(&entry("later", BETA, "main", "select 1", ""), cx));
    h.cx.run_until_parked();
    assert_eq!(h.ids(), ["late"]);
}

fn rollback_entry_row(read_only_db: &str) -> HistoryEntry {
    let mut row = entry("h1", ALPHA, read_only_db, "delete from t where x = 1", "2026-11-07T08:00:00.000Z");
    row.activity_kind = "data_change".into();
    row.operation = "DELETE".into();
    row.target = "t".into();
    row.rollback_sql = Some("delete from t where x = 2".into());
    row
}

fn table_rows(h: &Harness) -> Vec<i64> {
    let connection = Connection::open(h.dir.path().join("c1.db")).unwrap();
    if !h.key.is_empty() {
        unlock(&connection, &h.key);
    }
    let mut statement = connection.prepare("SELECT x FROM t ORDER BY x").unwrap();
    statement.query_map([], |row| row.get(0)).unwrap().map(Result::unwrap).collect()
}

/// The confirm is GPUI's `window.prompt` (a native `NSAlert` sheet on macOS, answered on a channel):
/// no nested modal run loop while the app is borrowed (review A1/B2). The test platform queues it.
#[gpui_kit::test]
fn rollback_asks_native_confirm_then_runs_guarded_and_records(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    h.seed(&[rollback_entry_row("main")]);
    h.open();
    h.click("history-row-0");
    // Cancel at the native alert: nothing runs.
    h.click("history-details-rollback");
    h.cx.run_until_parked();
    let (message, _) = h.cx.pending_prompt().expect("the native rollback confirm");
    assert_eq!(message, "Execute the rollback SQL generated for this history entry?");
    // A second click while the alert is up does not stack another one (`window.confirm` blocks).
    h.click("history-details-rollback");
    h.cx.run_until_parked();
    h.cx.simulate_prompt_answer("Cancel");
    h.cx.run_until_parked();
    assert!(!h.cx.has_pending_prompt(), "one alert only");
    assert_eq!(table_rows(&h), [1, 2]);
    assert!(!h.cx.update(|_, cx| h.panel.read(cx).is_rolling_back()));
    // OK: the script runs and a ROLLBACK row with `rollback_of` is saved.
    h.click("history-details-rollback");
    h.cx.run_until_parked();
    h.cx.simulate_prompt_answer("OK");
    let panel = h.panel.clone();
    let storage = h.storage.clone();
    wait_until(&mut h.cx, |cx| {
        let saved = block(storage.search_history_entries(HistorySearchRequest { limit: 200, ..Default::default() }))
            .map(|found| found.entries.len())
            .unwrap_or(0);
        cx.update(|_, cx| !panel.read(cx).is_rolling_back()) && saved == 2
    });
    assert_eq!(table_rows(&h), [1], "the rollback script ran");
    let rows = h.stored();
    let recorded = rows.iter().find(|row| row.operation == "ROLLBACK").expect("the rollback row");
    assert_eq!(recorded.sql, "delete from t where x = 2");
    assert_eq!(recorded.activity_kind, "data_change");
    assert!(recorded.success);
    assert_eq!(recorded.details_json.as_deref(), Some(r#"{"rollback_of":"h1"}"#));
    assert!(!h.has("history-details"), "success closes the dialog");
}

/// The guard seam: a read-only connection asks to unlock writes before the script is sent.
#[gpui_kit::test]
fn rollback_waits_on_the_read_only_guard(cx: &mut TestAppContext) {
    let mut h = harness(cx, true);
    h.seed(&[rollback_entry_row("main")]);
    h.open();
    h.click("history-row-0");
    h.click("history-details-rollback");
    h.cx.run_until_parked();
    h.cx.simulate_prompt_answer("OK");
    h.cx.run_until_parked();
    let panel = h.panel.clone();
    // The unlock prompt is pending: the run has not happened and the panel is still rolling back.
    assert!(h.cx.update(|_, cx| panel.read(cx).is_rolling_back()));
    assert_eq!(table_rows(&h), [1, 2]);
    assert_eq!(h.stored().len(), 1);
}

#[gpui_kit::test]
fn panel_is_session_state_and_closed_at_startup(cx: &mut TestAppContext) {
    let mut h = harness(cx, false);
    let workspace = h.workspace.clone();
    assert!(h.cx.update(|_, cx| !workspace.read(cx).right_panels().read(cx).is_open(RightPanel::History)));
    h.open();
    assert!(h.cx.update(|_, cx| workspace.read(cx).right_panels().read(cx).is_open(RightPanel::History)));
}

const SECRET: &str = "S3cr3t-hist-p27";

/// Every cell of `tables` in the app database, as text.
fn db_text(h: &Harness, tables: &[&str]) -> String {
    use rusqlite::types::Value as Sql;
    let conn = Connection::open(AppPaths::at(h.dir.path().join("data")).db_path).expect("open the database");
    let mut out = String::new();
    for table in tables {
        let mut statement = conn.prepare(&format!("SELECT * FROM {table}")).expect(table);
        let columns = statement.column_count();
        let mut rows = statement.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            for index in 0..columns {
                match row.get::<_, Sql>(index).unwrap() {
                    Sql::Text(text) => out.push_str(&text),
                    Sql::Blob(bytes) => out.push_str(&String::from_utf8_lossy(&bytes)),
                    Sql::Integer(number) => out.push_str(&number.to_string()),
                    Sql::Real(number) => out.push_str(&number.to_string()),
                    Sql::Null => {}
                }
                out.push('\n');
            }
        }
    }
    out
}

/// Clicks Rollback on row 0, confirms the native alert and waits until the run has ended.
fn confirm_rollback(h: &mut Harness) {
    h.open();
    h.click("history-row-0");
    h.click("history-details-rollback");
    h.cx.run_until_parked();
    h.cx.simulate_prompt_answer("OK");
    // The alert is async: its answer starts the run on the next turn, so wait for the run to start
    // and then to end (it can also be over already).
    h.cx.run_until_parked();
    let panel = h.panel.clone();
    let mut started = false;
    wait_until(&mut h.cx, |cx| {
        let rolling = cx.update(|_, cx| panel.read(cx).is_rolling_back());
        started |= rolling;
        started && !rolling
    });
}

/// The connection's password reaches the run path of a rollback; the history row it writes and every
/// other table stay free of it (global constraints, Secrets: the rollback history row).
#[gpui_kit::test]
fn successful_rollback_row_holds_no_secret(cx: &mut TestAppContext) {
    let mut h = harness_with_password(cx, false, SECRET);
    h.seed(&[rollback_entry_row("main")]);
    confirm_rollback(&mut h);
    assert_eq!(table_rows(&h), [1], "the rollback ran on the connection that holds the password");
    assert!(h.stored().iter().any(|row| row.operation == "ROLLBACK"), "the rollback row exists");
    let text = db_text(&h, &["history", "app_state", "tab_runtime_cache", "saved_sql_files", "saved_sql_folders"]);
    assert!(text.contains("delete from t where x = 2"), "the scan sees the rollback row");
    assert!(!text.contains(SECRET), "the password reached the database");
}

/// A rollback whose script fails: the error text is scrubbed before it is shown or kept, and nothing
/// persisted holds the password.
#[gpui_kit::test]
fn failed_rollback_holds_no_secret(cx: &mut TestAppContext) {
    let mut h = harness_with_password(cx, false, SECRET);
    let mut row = rollback_entry_row("main");
    row.rollback_sql = Some(format!("delete from table_that_is_not_there where note = '{}'", "x"));
    h.seed(&[row]);
    confirm_rollback(&mut h);
    assert_eq!(table_rows(&h), [1, 2], "the failed script changed nothing");
    let text = db_text(&h, &["history", "app_state", "tab_runtime_cache", "saved_sql_files", "saved_sql_folders"]);
    assert!(!text.contains(SECRET), "the password reached the database");
}
