//! Open-tab persistence over a real workspace (P2.7 Task 6): a restart, the debounce and flush, the
//! app-close drafts rule, the legacy and imported payloads, and the rule that no secret reaches the
//! rows a tab touches. Temp data dirs and SQLite files only; never the owner's data or the Keychain.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::grid::widths::WidthStateCache;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::query::query_surface::RunOptions;
use dbx_gpui::query::results::{OutputView, ResultCacheState};
use dbx_gpui::query::QuerySurface;
use dbx_gpui::services::{self, Services};
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::settings::SettingsStore;
use dbx_gpui::tabs::groups::SplitDirection;
use dbx_gpui::tabs::saver::OpenTabsSink;
use dbx_gpui::workspace::app_close::AppCloseHook;
use dbx_gpui::workspace::app_menu::CloseAction;
use dbx_gpui::workspace::title_bar::Toast;
use dbx_gpui::workspace::Workspace;
use futures::future::BoxFuture;
use gpui_kit::{px, size, AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext};
use rusqlite::Connection;
use serde_json::{json, Value};

const FIXTURE: &str = include_str!("fixtures/tabs-parity.json");
const SECRET: &str = "S3cr3t-p27";

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

fn sqlite(id: &str, name: &str, file: &Path, password: &str) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": id, "name": name, "db_type": "sqlite", "host": file.to_string_lossy(), "port": 0,
        "username": "", "password": password,
    }))
    .expect("sqlite config")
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
}

/// What a workspace is opened with.
#[derive(Default)]
struct Setup {
    /// Save the connection `c1` (the first open of a data dir).
    seed: bool,
    /// The connection's password.
    password: &'static str,
    /// An `app_state.open_tabs` row written before the workspace opens.
    payload: Option<Value>,
    /// `ui:` rows set before the workspace opens (the importer's legacy rows).
    rows: Vec<(&'static str, Value)>,
    /// Editor settings overrides.
    editor: Vec<(&'static str, Value)>,
    /// Return before the restore has finished.
    no_wait: bool,
    /// `tab_runtime_cache` rows written before the workspace opens: (key, payload, created_at,
    /// last_accessed_at), the times in ms.
    cache_rows: Vec<(&'static str, Vec<u8>, i64, i64)>,
    /// Also save `c2`, a SQLite connection (with `password`) whose file sits in a directory that does not
    /// exist, so every connect to it fails.
    failing_connection: bool,
}

/// A workspace over the temp data dir `dir`, connection `c1` on `dir/c1.db`.
fn open_workspace(cx: &mut TestAppContext, dir: &Path, setup: Setup) -> Harness {
    cx.executor().allow_parking();
    let file = dir.join("c1.db");
    let services = services::open(AppPaths::at(dir.join("data"))).expect("services");
    if setup.seed {
        let connection = Connection::open(&file).unwrap();
        // A SQLite connection's password is the cipher key of its file; dbx-core opens it as SQLCipher 4
        // first (the `cipher` and `legacy` pragmas are ignored by a plain SQLCipher build).
        if !setup.password.is_empty() {
            let _ = connection.pragma_update(None, "cipher", "sqlcipher");
            let _ = connection.pragma_update(None, "legacy", 4);
            connection.pragma_update(None, "key", setup.password).unwrap();
        }
        connection.execute_batch("CREATE TABLE IF NOT EXISTS users(id integer primary key, name text);").unwrap();
        drop(connection);
        block(services.connections().upsert(sqlite("c1", "Conn c1", &file, setup.password))).expect("save connection");
    }
    if setup.failing_connection {
        let missing = dir.join("no-such-dir").join("c2.db");
        block(services.connections().upsert(sqlite("c2", "Conn c2", &missing, setup.password)))
            .expect("save the failing connection");
    }
    if let Some(payload) = &setup.payload {
        block(services.storage.save_open_tabs_state(payload)).expect("seed the open-tabs row");
    }
    if !setup.cache_rows.is_empty() {
        for (key, payload, _, _) in &setup.cache_rows {
            block(services.storage.save_tab_runtime_cache(key, payload.clone(), 0, 0, Some("c1".into())))
                .expect("seed a cache row");
        }
        let db = Connection::open(AppPaths::at(dir.join("data")).db_path).unwrap();
        for (key, _, created_at, last_accessed_at) in &setup.cache_rows {
            db.execute(
                "UPDATE tab_runtime_cache SET created_at = ?2, last_accessed_at = ?3 WHERE cache_key = ?1",
                rusqlite::params![key, created_at, last_accessed_at],
            )
            .unwrap();
        }
    }
    let rt = services::runtime().unwrap();
    let mut settings = SettingsStore::open(services.storage.clone(), rt).expect("settings");
    for (key, value) in &setup.rows {
        settings.set_raw(key, value.clone()).expect("set a row");
    }
    let mut editor_settings = EditorSettingsView::load(&services.storage, rt);
    for (key, value) in &setup.editor {
        editor_settings.set_raw(key, value.clone());
    }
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
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1280.), px(800.)));
    let mut harness = Harness { workspace, cx };
    if !setup.no_wait {
        harness.wait_ready();
    }
    harness
}

impl Harness {
    fn wait_ready(&mut self) {
        let workspace = self.workspace.clone();
        wait_until(&mut self.cx, |cx| cx.update(|_, cx| workspace.read(cx).open_tabs_ready()));
    }

    fn storage(&mut self) -> dbx_core::storage::Storage {
        self.cx.update(|_, cx| cx.global::<Services>().storage.clone())
    }

    /// The `app_state.open_tabs` row.
    fn row(&mut self) -> Option<Value> {
        let storage = self.storage();
        block(storage.load_open_tabs_state()).expect("load the row")
    }

    /// `flushPendingPersist`, awaited.
    fn flush(&mut self) -> Result<(), String> {
        let workspace = self.workspace.clone();
        let task = self.cx.update(|_, cx| workspace.update(cx, |workspace, cx| workspace.flush_open_tabs(cx)));
        self.cx.foreground_executor().block_test(task)
    }

    fn quick_start(&mut self) -> String {
        self.quick_start_on("c1")
    }

    fn quick_start_on(&mut self, connection_id: &str) -> String {
        let workspace = self.workspace.clone();
        self.cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.open_connection_query(connection_id, window, cx))
        });
        self.cx.run_until_parked();
        self.cx.update(|_, cx| self.workspace.read(cx).tab_store().read(cx).active_tab_id().unwrap().to_string())
    }

    fn surface(&mut self, id: &str) -> Entity<QuerySurface> {
        self.cx.update(|_, cx| self.workspace.read(cx).restored_query_surface(id)).expect("a query tab")
    }

    fn set_sql(&mut self, id: &str, sql: &str) {
        let surface = self.surface(id);
        self.cx.update(|window, cx| surface.update(cx, |surface, cx| surface.set_sql(sql, window, cx)));
        self.cx.run_until_parked();
    }

    fn sql(&mut self, id: &str) -> String {
        let surface = self.surface(id);
        self.cx.update(|_, cx| surface.read(cx).sql(cx))
    }

    fn snapshot(&mut self) -> Snapshot {
        let workspace = self.workspace.clone();
        self.cx.update(|_, cx| {
            let store = workspace.read(cx).tab_store().read(cx);
            Snapshot {
                tabs: store
                    .tabs()
                    .iter()
                    .map(|tab| (tab.id.clone(), tab.title.clone(), tab.pinned, tab.sql.clone()))
                    .collect(),
                groups: store
                    .groups()
                    .iter()
                    .map(|group| (group.id.clone(), group.tab_ids.clone(), group.active_tab_id.clone()))
                    .collect(),
                focused: store.focused_group_id().to_string(),
                active: store.active_tab_id().map(str::to_string),
                sizes: store.sizes().to_vec(),
            }
        })
    }

    fn close_window(&mut self) {
        self.cx.update(|window, _| window.remove_window());
        self.cx.run_until_parked();
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.cx.run_until_parked();
    }

    /// Records what the quit does instead of quitting.
    fn watch_close(&mut self) -> Rc<Cell<Option<CloseAction>>> {
        let closed = Rc::new(Cell::new(None));
        let seen = closed.clone();
        self.cx.update(|_, cx| {
            cx.set_global(AppCloseHook(Rc::new(move |action: CloseAction, _: &mut gpui_kit::App| {
                seen.set(Some(action))
            })))
        });
        closed
    }

    fn request_quit(&mut self) {
        let workspace = self.workspace.clone();
        self.cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.request_app_close(CloseAction::Quit, window, cx))
        });
        self.cx.run_until_parked();
    }

    /// Turns auto-keep on in tab `id`'s result pane.
    fn auto_keep(&mut self, id: &str) {
        let surface = self.surface(id);
        let pane = self.cx.update(|_, cx| surface.read(cx).result_pane().clone());
        self.cx.update(|_, cx| pane.update(cx, |pane, cx| pane.toggle_auto_keep(cx)));
        self.cx.run_until_parked();
    }

    /// `evictCachedResult` on tab `id` (it must not be in front), awaited.
    fn evict(&mut self, id: &str) -> bool {
        let surface = self.surface(id);
        let task = self.cx.update(|_, cx| surface.update(cx, |surface, cx| surface.evict_cached_result(cx)));
        self.cx.foreground_executor().block_test(task)
    }

    fn activate(&mut self, id: &str) {
        let store = self.cx.update(|_, cx| self.workspace.read(cx).tab_store().clone());
        self.cx.update(|_, cx| {
            store.update(cx, |store, cx| {
                assert!(store.activate(id));
                cx.notify();
            })
        });
        self.cx.run_until_parked();
    }

    /// The first cell of tab `id`'s displayed result, as JSON text.
    fn first_cell(&mut self, id: &str) -> Option<String> {
        let surface = self.surface(id);
        self.cx.update(|_, cx| {
            surface
                .read(cx)
                .results(cx)
                .displayed()
                .and_then(|displayed| displayed.active_set())
                .and_then(|set| set.result.rows.value(0, 0))
                .map(|value| value.to_string())
        })
    }

    fn cache_state(&mut self, id: &str) -> (bool, Option<ResultCacheState>) {
        let surface = self.surface(id);
        self.cx.update(|_, cx| {
            let cache = surface.read(cx).results(cx).tab_cache();
            (cache.evicted, cache.state)
        })
    }

    fn cache_keys(&mut self) -> Vec<String> {
        let storage = self.storage();
        let mut keys: Vec<String> =
            block(storage.list_tab_runtime_cache_metadata()).unwrap().into_iter().map(|row| row.key).collect();
        keys.sort();
        keys
    }

    fn run_sql(&mut self, id: &str, sql: &str) {
        let surface = self.surface(id);
        let done = Rc::new(Cell::new(false));
        let flag = done.clone();
        let sql = sql.to_string();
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
}

#[derive(Debug, PartialEq)]
struct Snapshot {
    /// (id, title, pinned, sql)
    tabs: Vec<(String, String, bool, String)>,
    /// (id, tab ids, active tab)
    groups: Vec<(String, Vec<String>, Option<String>)>,
    focused: String,
    active: Option<String>,
    sizes: Vec<f64>,
}

fn saved_tab(id: &str, extra: Value) -> Value {
    let mut tab =
        json!({ "id": id, "title": id, "connectionId": "c1", "database": "main", "sql": "select 1", "mode": "query" });
    if let (Some(tab), Some(extra)) = (tab.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            tab.insert(key.clone(), value.clone());
        }
    }
    tab
}

// ---------------------------------------------------------------------------------------------
// Restart
// ---------------------------------------------------------------------------------------------

/// Three tabs (one pinned) in two groups: dropped and rebuilt from the same data dir, everything is equal.
#[gpui_kit::test]
fn restart_restores_tabs_groups_and_active(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().expect("temp dir");
    let before = {
        let mut h = open_workspace(cx, root.path(), Setup { seed: true, ..Setup::default() });
        let ids: Vec<String> = (0..3).map(|_| h.quick_start()).collect();
        for (index, id) in ids.iter().enumerate() {
            h.set_sql(id, &format!("select {}", index + 1));
        }
        let store = h.cx.update(|_, cx| h.workspace.read(cx).tab_store().clone());
        h.cx.update(|_, cx| {
            store.update(cx, |store, cx| {
                store.toggle_pinned(&ids[1]);
                assert!(store.split(&ids[2], SplitDirection::Right, "g2".into()));
                cx.notify();
            })
        });
        h.cx.run_until_parked();
        assert_eq!(h.flush(), Ok(()));
        let before = h.snapshot();
        assert_eq!(before.groups.len(), 2);
        assert!(before.tabs.iter().any(|tab| tab.2), "one tab is pinned");
        h.close_window();
        before
    };
    let mut h = open_workspace(cx, root.path(), Setup::default());
    assert_eq!(h.snapshot(), before);
}

/// A scratch tab's unsaved text is a draft: it comes back after a restart.
#[gpui_kit::test]
fn scratch_draft_survives_restart(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().expect("temp dir");
    let id = {
        let mut h = open_workspace(cx, root.path(), Setup { seed: true, ..Setup::default() });
        let id = h.quick_start();
        h.set_sql(&id, "select 'a draft that was never saved'");
        assert_eq!(h.flush(), Ok(()));
        h.close_window();
        id
    };
    let mut h = open_workspace(cx, root.path(), Setup::default());
    assert_eq!(h.sql(&id), "select 'a draft that was never saved'");
    let dirty = h.cx.update(|_, cx| h.workspace.read(cx).tab_store().read(cx).is_dirty(&id));
    assert!(dirty, "the draft is still unsaved");
}

/// Until the restore has finished nothing is written, so an empty store never replaces the payload.
#[gpui_kit::test]
fn empty_workspace_does_not_overwrite_payload(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().expect("temp dir");
    let payload = json!({ "tabs": [saved_tab("kept", json!({}))], "activeTabId": "kept" });
    let mut h = open_workspace(
        cx,
        root.path(),
        Setup { seed: true, payload: Some(payload.clone()), no_wait: true, ..Setup::default() },
    );
    let ready = h.cx.update(|_, cx| h.workspace.read(cx).open_tabs_ready());
    assert!(!ready, "the restore is still on its way");
    assert_eq!(h.flush(), Ok(()));
    assert_eq!(h.row(), Some(payload), "the row is untouched");
    h.wait_ready();
    let snapshot = h.snapshot();
    assert_eq!(snapshot.tabs.len(), 1);
    assert_eq!(snapshot.tabs[0].0, "kept");
}

/// Closing the last tab is a change like any other: the empty payload is written, so the tab does not
/// come back (`saveTabs` writes `tabs: []`, `QS:714-730`).
#[gpui_kit::test]
fn closing_every_tab_persists_the_empty_state(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().expect("temp dir");
    let mut h = open_workspace(cx, root.path(), Setup { seed: true, ..Setup::default() });
    let id = h.quick_start();
    assert_eq!(h.flush(), Ok(()));
    assert_eq!(h.row().unwrap()["tabs"].as_array().unwrap().len(), 1);
    let workspace = h.workspace.clone();
    h.cx.update(|window, cx| {
        workspace.update(cx, |workspace, cx| workspace.request_close_tabs(vec![id.clone()], window, cx))
    });
    h.cx.run_until_parked();
    assert_eq!(h.flush(), Ok(()));
    let row = h.row().unwrap();
    assert_eq!(row["tabs"], json!([]));
    assert!(row.get("groups").is_none(), "no groups are written without tabs");
}

// ---------------------------------------------------------------------------------------------
// The app-close drafts rule
// ---------------------------------------------------------------------------------------------

/// Quit writes what is pending: no flush by hand, no wait for the 300 ms.
#[gpui_kit::test]
fn quit_flushes_pending_write(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().expect("temp dir");
    let mut h = open_workspace(cx, root.path(), Setup { seed: true, ..Setup::default() });
    let closed = h.watch_close();
    let id = h.quick_start();
    h.set_sql(&id, "select 'pending'");
    h.request_quit();
    wait_until(&mut h.cx, |_| closed.get().is_some());
    assert_eq!(closed.get(), Some(CloseAction::Quit));
    let row = h.row().expect("the row was written");
    assert_eq!(row["tabs"][0]["sql"], json!("select 'pending'"));
}

/// `keep-drafts` (the default): a dirty query tab is not asked about; its draft is written.
#[gpui_kit::test]
fn quit_keep_drafts_persists_without_prompt(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().expect("temp dir");
    let mut h = open_workspace(cx, root.path(), Setup { seed: true, ..Setup::default() });
    let closed = h.watch_close();
    let id = h.quick_start();
    h.set_sql(&id, "select 'draft'");
    h.request_quit();
    let asked = h.cx.update(|_, cx| h.workspace.read(cx).close_confirm().is_some());
    assert!(!asked, "no dialog for a dirty query tab in keep-drafts mode");
    wait_until(&mut h.cx, |_| closed.get().is_some());
    assert_eq!(h.row().unwrap()["tabs"][0]["sql"], json!("select 'draft'"));
}

/// `prompt`: every dirty tab is asked. Cancel keeps the app running; Discard reverts the text and quits.
#[gpui_kit::test]
fn quit_prompt_mode_asks(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().expect("temp dir");
    let mut h = open_workspace(
        cx,
        root.path(),
        Setup { seed: true, editor: vec![("appCloseUnsavedTabsMode", json!("prompt"))], ..Setup::default() },
    );
    let closed = h.watch_close();
    let id = h.quick_start();
    h.set_sql(&id, "select 'draft'");
    h.request_quit();
    let message =
        h.cx.update(|_, cx| h.workspace.read(cx).close_confirm().map(|dialog| dialog.read(cx).message().to_string()));
    let message = message.expect("the unsaved-changes dialog opens");
    assert!(message.contains("quit"), "the app-close text: {message}");
    assert_eq!(closed.get(), None);

    h.click("close-confirm-cancel");
    assert_eq!(closed.get(), None, "Cancel stops the quit");
    assert!(h.cx.update(|_, cx| h.workspace.read(cx).close_confirm().is_none()));
    assert_eq!(h.sql(&id), "select 'draft'");

    h.request_quit();
    h.click("close-confirm-discard");
    wait_until(&mut h.cx, |_| closed.get().is_some());
    assert_eq!(h.sql(&id), "", "Discard reverts the text; the tab stays");
    assert_eq!(h.snapshot().tabs.len(), 1);
    assert_eq!(h.row().unwrap()["tabs"][0]["sql"], json!(""));
}

struct FailingSink;

impl OpenTabsSink for FailingSink {
    fn write(&self, _: Value) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Err("disk full".to_string()) })
    }
}

/// The drafts must reach the disk: a failed write cancels the quit and says why.
#[gpui_kit::test]
fn persist_failure_cancels_quit(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().expect("temp dir");
    let mut h = open_workspace(cx, root.path(), Setup { seed: true, ..Setup::default() });
    let closed = h.watch_close();
    let id = h.quick_start();
    h.set_sql(&id, "select 'draft'");
    let workspace = h.workspace.clone();
    h.cx.update(|_, cx| workspace.update(cx, |workspace, _| workspace.replace_open_tabs_sink(Arc::new(FailingSink))));
    h.request_quit();
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| Toast::message(cx)).is_some());
    let toast = h.cx.update(|_, cx| Toast::message(cx)).unwrap().to_string();
    assert!(toast.contains("disk full"), "{toast}");
    std::thread::sleep(Duration::from_millis(50));
    h.cx.run_until_parked();
    assert_eq!(closed.get(), None, "the quit is cancelled");
    assert_eq!(h.snapshot().tabs.len(), 1);
}

// ---------------------------------------------------------------------------------------------
// Payloads from elsewhere
// ---------------------------------------------------------------------------------------------

/// A payload written by the Tauri app (`serializeOpenTabs` of the fixture) restores with the same titles
/// and order; the kinds this build has no surface for are kept in the payload, not drawn. A structure tab
/// (P3.4) is drawn, and its draft is written back as read while its editor has not started.
#[gpui_kit::test]
fn imported_tauri_payload_restores(cx: &mut TestAppContext) {
    let fixture: Value = serde_json::from_str(FIXTURE).expect("fixture");
    let mut payload = fixture["restoreOpenTabsPayload"][0]["payload"].clone();
    assert_eq!(fixture["restoreOpenTabsPayload"][0]["name"], json!("round trip"));
    let tabs: Vec<Value> = payload["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tab| {
            let mut tab = tab.clone();
            tab["connectionId"] = json!("c1");
            tab
        })
        .collect();
    payload["tabs"] = Value::Array(tabs.clone());
    let drawn = |tab: &&Value| matches!(tab["mode"].as_str(), Some("query" | "data" | "structure"));
    let want_titles: Vec<String> =
        tabs.iter().filter(drawn).map(|tab| tab["title"].as_str().unwrap().to_string()).collect();
    let parked: Vec<String> =
        tabs.iter().filter(|tab| !drawn(tab)).map(|tab| tab["id"].as_str().unwrap().to_string()).collect();
    assert!(!parked.is_empty() && !want_titles.is_empty());

    let root = tempfile::tempdir().expect("temp dir");
    let mut h = open_workspace(cx, root.path(), Setup { seed: true, payload: Some(payload), ..Setup::default() });
    let snapshot = h.snapshot();
    let titles: Vec<String> = snapshot.tabs.iter().map(|tab| tab.1.clone()).collect();
    assert_eq!(titles, want_titles);
    assert_eq!(snapshot.active.as_deref(), Some("p-saved-dirty"));

    // The parked tabs are written back as they were read.
    assert_eq!(h.flush(), Ok(()));
    let row = h.row().unwrap();
    let written: Vec<&Value> = row["tabs"].as_array().unwrap().iter().collect();
    for id in parked.iter().chain(std::iter::once(&"p-structure".to_string())) {
        let original = tabs.iter().find(|tab| tab["id"] == json!(id)).unwrap();
        let kept = written.iter().find(|tab| tab["id"] == json!(id)).unwrap_or_else(|| panic!("{id} was dropped"));
        for key in ["structureDraft", "mqTenant", "nacosNamespace", "objectBrowser", "mongoEditTarget"] {
            assert_eq!(kept.get(key), original.get(key), "{id}.{key}");
        }
    }
}

/// With no `open_tabs` row, the importer's `ui:legacy:dbx-open-tabs` rows restore once, are written
/// to `open_tabs`, and are then removed.
#[gpui_kit::test]
fn legacy_local_storage_rows_migrate_once(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().expect("temp dir");
    let legacy = json!([saved_tab("legacy-a", json!({})), saved_tab("legacy-b", json!({}))]).to_string();
    let rows = vec![
        ("ui:legacy:dbx-open-tabs", Value::String(legacy)),
        ("ui:legacy:dbx-active-tab", Value::String("legacy-b".into())),
    ];
    let mut h = open_workspace(cx, root.path(), Setup { seed: true, rows, ..Setup::default() });
    let snapshot = h.snapshot();
    assert_eq!(snapshot.tabs.iter().map(|tab| tab.0.as_str()).collect::<Vec<_>>(), ["legacy-a", "legacy-b"]);
    assert_eq!(snapshot.active.as_deref(), Some("legacy-b"));
    wait_until(&mut h.cx, |cx| {
        cx.update(|_, cx| {
            let store = cx.global::<SettingsStore>();
            store.raw("ui:legacy:dbx-open-tabs").is_none_or(Value::is_null)
        })
    });
    let row = h.row().expect("the migrated state is written");
    assert_eq!(row["tabs"].as_array().unwrap().len(), 2);
    assert_eq!(row["groups"][0]["id"], json!("main"));
    let active = h.cx.update(|_, cx| cx.global::<SettingsStore>().raw("ui:legacy:dbx-active-tab").cloned());
    assert!(active.is_none_or(|value| value.is_null()), "the old rows are removed after the write");
}

/// `openTabsRestoreMode` pinned / none, as `restoreOpenTabsPayload` filters.
#[gpui_kit::test]
fn restore_mode_setting_filters_the_payload(cx: &mut TestAppContext) {
    let payload = json!({
        "tabs": [saved_tab("pinned", json!({ "pinned": true })), saved_tab("plain", json!({}))],
        "activeTabId": "plain",
    });
    let root = tempfile::tempdir().expect("temp dir");
    {
        let mut h = open_workspace(
            cx,
            root.path(),
            Setup {
                seed: true,
                payload: Some(payload.clone()),
                editor: vec![("openTabsRestoreMode", json!("pinned"))],
                ..Setup::default()
            },
        );
        let snapshot = h.snapshot();
        assert_eq!(snapshot.tabs.iter().map(|tab| tab.0.as_str()).collect::<Vec<_>>(), ["pinned"]);
        h.close_window();
    }
    let root = tempfile::tempdir().expect("temp dir");
    let mut h = open_workspace(
        cx,
        root.path(),
        Setup {
            seed: true,
            payload: Some(payload),
            editor: vec![("openTabsRestoreMode", json!("none"))],
            ..Setup::default()
        },
    );
    assert!(h.snapshot().tabs.is_empty());
    // `none` clears the payload so it does not reappear when the setting changes back.
    assert_eq!(h.flush(), Ok(()));
    assert_eq!(h.row().unwrap()["tabs"], json!([]));
}

/// The selection is clamped to the text, and the output view, the pane flag and the dragged column
/// widths of `uiState` come back with the tab (P2.5's grid view state).
#[gpui_kit::test]
fn editor_selection_and_viewport_restore_clamped(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().expect("temp dir");
    let payload = json!({
        "tabs": [saved_tab("a", json!({
            "sql": "abc",
            "editorSelection": { "anchor": 10, "head": -4.7 },
            "editorViewport": { "scrollTop": -5, "scrollLeft": 3.5 },
        }))],
        "activeTabId": "a",
    });
    let mut h = open_workspace(cx, root.path(), Setup { seed: true, payload: Some(payload), ..Setup::default() });
    let surface = h.surface("a");
    let selection = h.cx.update(|_, cx| surface.read(cx).editor().read(cx).selection(cx));
    assert_eq!(selection, 0..3, "anchor 10 is clamped to the text, head -4.7 to the start");
    // The next save carries the same clamped state, with the scroll never negative.
    assert_eq!(h.flush(), Ok(()));
    let tab = h.row().unwrap()["tabs"][0].clone();
    // The editor reports a range without a direction, so a reversed selection comes back forward.
    assert_eq!(tab["editorSelection"], json!({ "anchor": 0, "head": 3 }));
    assert!(tab["editorViewport"]["scrollTop"].as_f64().unwrap() >= 0.0);
}

#[gpui_kit::test]
fn grid_view_state_restores(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().expect("temp dir");
    let key = "result-column-width-grid-tab-0";
    let payload = json!({
        "tabs": [saved_tab("grid-tab", json!({
            "uiState": {
                "activeOutputView": "summary",
                "resultPaneOpen": true,
                "page": { "query": { "gridColumnWidths": {
                    key: { "structure": "s", "measurement": "m", "widths": { "1": 222.0 } }
                } } },
            },
        }))],
        "activeTabId": "grid-tab",
    });
    let mut h = open_workspace(cx, root.path(), Setup { seed: true, payload: Some(payload), ..Setup::default() });
    let surface = h.surface("grid-tab");
    let (view, open) = h.cx.update(|_, cx| {
        let surface = surface.read(cx);
        (surface.output_view(cx), surface.result_model().read(cx).pane_open())
    });
    assert_eq!(view, OutputView::Summary);
    assert!(open);
    // Column widths are memory only (Vue `dataGridColumnWidthState.ts`): a width key an earlier build
    // saved is ignored on restore and dropped on the next save.
    let restored = h.cx.update(|_, cx| cx.try_global::<WidthStateCache>().is_some_and(|cache| cache.contains(key)));
    assert!(!restored, "a saved width is not restored");
    assert_eq!(h.flush(), Ok(()));
    let ui = h.row().unwrap()["tabs"][0]["uiState"].clone();
    assert_eq!(ui["activeOutputView"], json!("summary"));
    assert!(ui["page"]["query"].get("gridColumnWidths").is_none(), "the width key is stripped");
}

/// A restored data tab is a surface that has not loaded: it loads when it is first in front.
#[gpui_kit::test]
fn restored_data_tab_loads_when_first_in_front(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().expect("temp dir");
    let data = saved_tab(
        "data-tab",
        json!({ "mode": "data", "title": "users", "sql": "", "schema": null,
                "tableMeta": { "tableName": "users", "schema": null, "tableType": "TABLE" } }),
    );
    let payload = json!({ "tabs": [saved_tab("query-tab", json!({})), data], "activeTabId": "query-tab" });
    let mut h = open_workspace(cx, root.path(), Setup { seed: true, payload: Some(payload), ..Setup::default() });
    let workspace = h.workspace.clone();
    let loaded = |h: &mut Harness| -> bool {
        h.cx.update(|_, cx| {
            workspace.read(cx).data_surfaces(cx).first().is_some_and(|(_, surface)| surface.read(cx).grid().is_some())
        })
    };
    assert_eq!(h.cx.update(|_, cx| workspace.read(cx).data_surfaces(cx).len()), 1);
    assert!(!loaded(&mut h), "nothing connects or loads for a tab that is behind");
    h.cx.update(|window, cx| workspace.update(cx, |workspace, cx| workspace.activate_tab("data-tab", window, cx)));
    for _ in 0..800 {
        h.cx.run_until_parked();
        if loaded(&mut h) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("the data tab did not load when it came to the front");
}

// ---------------------------------------------------------------------------------------------
// Secrets
// ---------------------------------------------------------------------------------------------

fn scan(db: &Path, needle: &str, tables: &[&str]) -> Vec<String> {
    use rusqlite::types::Value as Sql;
    let conn = Connection::open(db).expect("open the database");
    let mut hits = Vec::new();
    for table in tables {
        let exists: i64 = conn
            .query_row("SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1", [table], |row| {
                row.get(0)
            })
            .unwrap();
        if exists == 0 {
            continue;
        }
        let mut statement = conn.prepare(&format!("SELECT * FROM {table}")).unwrap();
        let columns = statement.column_count();
        let mut rows = statement.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            for index in 0..columns {
                let text = match row.get::<_, Sql>(index).unwrap() {
                    Sql::Text(text) => text,
                    Sql::Blob(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                    Sql::Integer(number) => number.to_string(),
                    Sql::Real(number) => number.to_string(),
                    Sql::Null => String::new(),
                };
                if text.contains(needle) {
                    hits.push(format!("{table} column {index}"));
                }
            }
        }
    }
    hits
}

/// A connection whose password is `S3cr3t-p27`: a tab is opened, run, run again with an error and saved;
/// no row the tab layer writes holds the string. Tasks 7 (the result cache) and 9 (the library) run the
/// same scan over their tables, which are listed here already.
#[gpui_kit::test]
fn persisted_state_holds_no_secrets(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().expect("temp dir");
    let mut h = open_workspace(
        cx,
        root.path(),
        Setup { seed: true, password: SECRET, failing_connection: true, ..Setup::default() },
    );
    // A failed connect: `c2` carries the password but its file cannot be opened.
    let failing = h.quick_start_on("c2");
    h.run_sql(&failing, "select 1");
    // Save-to-library: the saved file keeps the connection id and the SQL, never the password.
    let library_tab = h.quick_start();
    h.set_sql(&library_tab, "select 'library' as kept");
    let (workspace, sql) = (h.workspace.clone(), "select 'library' as kept".to_string());
    let saved = h.cx.update(|_, cx| {
        let store = workspace.read(cx).saved_sql().clone();
        store.update(cx, |store, cx| {
            store.save_file(
                dbx_gpui::saved_sql::store::SaveFileRequest {
                    id: None,
                    connection_id: "c1".into(),
                    folder_id: None,
                    name: "kept".into(),
                    database: "main".into(),
                    catalog: None,
                    schema: None,
                    sql,
                },
                cx,
            )
        })
    });
    assert!(h.cx.foreground_executor().block_test(saved).is_ok(), "the library save succeeded");
    let id = h.quick_start();
    h.set_sql(&id, "select 1 as one");
    h.run_sql(&id, "select 1 as one");
    h.run_sql(&id, "select * from a_table_that_is_not_there");
    // Task 7: kept runs are written to `tab_runtime_cache` and evicted, and the tab's displayed result is
    // evicted too once another tab is in front.
    h.auto_keep(&id);
    h.run_sql(&id, "select 2 as two");
    h.run_sql(&id, "select 3 as three");
    let _other = h.quick_start();
    assert!(h.evict(&id), "the result was evicted");
    let storage = h.storage();
    wait_until(&mut h.cx, |_| block(storage.list_tab_runtime_cache_metadata()).unwrap().len() >= 3);
    assert_eq!(h.flush(), Ok(()));
    let row = h.row().unwrap().to_string();
    assert!(!row.contains(SECRET), "the open-tabs payload holds a secret");
    let db = AppPaths::at(root.path().join("data")).db_path;
    let hits =
        scan(&db, SECRET, &["app_state", "tab_runtime_cache", "history", "saved_sql_files", "saved_sql_folders"]);
    assert!(hits.is_empty(), "the secret reached {hits:?}");
    // The scan can see what it is looking at: the library row and the failed run's history row exist.
    assert!(!scan(&db, "select 'library'", &["saved_sql_files"]).is_empty(), "the library row was written");
    assert!(!scan(&db, "select 1", &["history"]).is_empty(), "the failed run left a history row");
}

/// A tab linked to an external SQL file keeps its link (path, stored version, missing flag) across a
/// restart; its title is the file's name again. The change check runs when the tab is first in front
/// (Task 10), not at restore.
#[gpui_kit::test]
fn external_file_tab_restores_its_link(cx: &mut TestAppContext) {
    use dbx_gpui::tabs::model::FileVersion;

    let root = tempfile::tempdir().expect("temp dir");
    let file = root.path().join("notes.sql");
    std::fs::write(&file, "select 'file'").unwrap();
    let path = file.to_string_lossy().to_string();
    let payload = json!({
        "tabs": [saved_tab("ext", json!({
            "title": "stale title", "sql": "select 'file'", "originalSql": "select 'file'",
            "externalSqlPath": path,
            "externalSqlFileVersion": { "sizeBytes": 13, "modifiedNs": "1", "contentHash": "abc" },
        })), saved_tab("front", json!({}))],
        // Another tab is in front: the change check runs when the linked tab is first shown (Task 10),
        // and it would replace the seeded version with the file's real one.
        "activeTabId": "front",
    });
    let mut h = open_workspace(cx, root.path(), Setup { seed: true, payload: Some(payload), ..Setup::default() });
    let workspace = h.workspace.clone();
    let (link, title) = h.cx.update(|_, cx| {
        let store = workspace.read(cx).tab_store().read(cx);
        let tab = store.tab("ext").expect("the tab");
        (tab.external.clone().expect("a linked tab"), tab.title.clone())
    });
    assert_eq!(link.path, path);
    assert_eq!(link.version, Some(FileVersion { size_bytes: 13, modified_ns: "1".into(), content_hash: "abc".into() }));
    assert!(!link.missing);
    assert_eq!(title, "notes.sql");
    // It is written back as a file-backed tab: clean, so no baseline.
    assert_eq!(h.flush(), Ok(()));
    let saved = h.row().unwrap()["tabs"][0].clone();
    assert_eq!(saved["externalSqlPath"], json!(path));
    assert_eq!(saved["externalSqlFileVersion"]["contentHash"], json!("abc"));
}

// ---------------------------------------------------------------------------------------------
// Result runtime cache (Task 7)
// ---------------------------------------------------------------------------------------------

fn tab_evicted(h: &mut Harness, id: &str) -> bool {
    h.cache_state(id).0
}

/// A tab's result evicted to `tab_runtime_cache` survives a restart: the tab comes back evicted (state
/// `Disk`), nothing is read until it is in front, then the rows come back from the cache, not from a re-run.
#[gpui_kit::test]
fn restart_lazy_loads_evicted_result(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().expect("temp dir");
    let (evicted, other) = {
        let mut h = open_workspace(cx, root.path(), Setup { seed: true, ..Setup::default() });
        let evicted = h.quick_start();
        h.run_sql(&evicted, "select 7 as seven");
        let other = h.quick_start();
        assert!(h.evict(&evicted));
        assert_eq!(h.first_cell(&evicted), None, "the rows left memory");
        assert_eq!(h.flush(), Ok(()));
        let saved = h.row().unwrap();
        let tab = saved["tabs"].as_array().unwrap().iter().find(|tab| tab["id"] == json!(evicted)).unwrap().clone();
        assert_eq!(tab["resultEvicted"], json!(true));
        assert_eq!(tab["resultCacheKey"], json!(format!("tab:{evicted}:result")));
        h.close_window();
        (evicted, other)
    };
    let mut h = open_workspace(cx, root.path(), Setup::default());
    assert_eq!(h.snapshot().active.as_deref(), Some(other.as_str()));
    assert_eq!(h.cache_state(&evicted), (true, Some(ResultCacheState::Disk)));
    assert_eq!(h.first_cell(&evicted), None, "nothing is read before the tab is shown");
    h.activate(&evicted);
    for _ in 0..800 {
        if h.first_cell(&evicted).is_some() {
            break;
        }
        h.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(h.first_cell(&evicted).as_deref(), Some("7"));
    assert!(!tab_evicted(&mut h, &evicted));
    // Written back as no longer evicted.
    assert_eq!(h.flush(), Ok(()));
    let saved = h.row().unwrap();
    let tab = saved["tabs"].as_array().unwrap().iter().find(|tab| tab["id"] == json!(evicted)).unwrap().clone();
    assert!(tab.get("resultEvicted").is_none(), "{tab}");
}

/// Waits until tab `id`'s cache state is `state`.
fn wait_cache_state(h: &mut Harness, id: &str, state: ResultCacheState) {
    for _ in 0..800 {
        if h.cache_state(id).1 == Some(state) {
            return;
        }
        h.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("tab {id} never reached {state:?}");
}

/// Waits until tab `id`'s result is evicted.
fn wait_evicted(h: &mut Harness, id: &str) {
    for _ in 0..800 {
        if tab_evicted(h, id) {
            return;
        }
        h.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("tab {id} was never evicted");
}

/// Ruling R2: a tab whose cache row is gone, and one whose row is a Tauri msgpack snapshot, show Vue's missing
/// state (`grid.cachedResultUnavailable` with "Run query again"), never an error.
#[gpui_kit::test]
fn missing_cache_row_shows_missing_state(cx: &mut TestAppContext) {
    use base64::Engine as _;
    let root = tempfile::tempdir().expect("temp dir");
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let tauri = base64::engine::general_purpose::STANDARD
        .decode(fixture["tabResultSnapshotBytes"][0]["base64"].as_str().unwrap())
        .unwrap();
    let evicted = |id: &str| {
        saved_tab(
            id,
            json!({
                "resultEvicted": true, "resultCacheKey": format!("tab:{id}:result"), "lastExecutedSql": "select 5",
                "uiState": { "activeOutputView": "result", "resultPaneOpen": true },
            }),
        )
    };
    let payload = json!({ "tabs": [evicted("gone"), evicted("tauri")], "activeTabId": "gone" });
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    let mut h = open_workspace(
        cx,
        root.path(),
        Setup {
            seed: true,
            payload: Some(payload),
            cache_rows: vec![("tab:tauri:result", tauri, now, now)],
            ..Setup::default()
        },
    );
    wait_cache_state(&mut h, "gone", ResultCacheState::Missing);
    assert!(tab_evicted(&mut h, "gone"));
    wait_until(&mut h.cx, |cx| cx.debug_bounds("result-cache-missing").is_some());
    assert!(h.cx.debug_bounds("result-cache-reexecute").is_some(), "the tab has SQL to run again");

    h.activate("tauri");
    wait_cache_state(&mut h, "tauri", ResultCacheState::Missing);
    assert_eq!(h.first_cell("tauri"), None);
}

/// `scheduleResultCacheMaintenance` after the restore: the rows the restored tabs name stay; an orphan past
/// its 24 h grace and a row not read for 30 days go; a recent orphan stays.
#[gpui_kit::test]
fn startup_prune_drops_orphans_and_old_rows(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().expect("temp dir");
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    let day = 86_400_000_i64;
    let payload = json!({
        "tabs": [saved_tab("live", json!({ "resultEvicted": true, "resultCacheKey": "tab:live:result" }))],
        "activeTabId": "live",
    });
    let mut h = open_workspace(
        cx,
        root.path(),
        Setup {
            seed: true,
            payload: Some(payload),
            cache_rows: vec![
                ("tab:live:result", b"x".to_vec(), now - 40 * day, now - 40 * day),
                ("tab:gone:result", b"x".to_vec(), now - 2 * day, now - 2 * day),
                ("tab:recent:result", b"x".to_vec(), now - 1000, now - 1000),
                ("tab:stale:result", b"x".to_vec(), now - 1000, now - 31 * day),
            ],
            ..Setup::default()
        },
    );
    for _ in 0..800 {
        if h.cache_keys().len() <= 2 {
            break;
        }
        h.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    // The live row stays although it is old and does not decode (the tab in front shows it as missing).
    assert_eq!(h.cache_keys(), ["tab:live:result", "tab:recent:result"]);
}

fn keys_with_prefix(h: &mut Harness, prefix: &str) -> usize {
    h.cache_keys().iter().filter(|key| key.starts_with(prefix)).count()
}

/// `closeTab` deletes the tab's rows: its own and every run's. Another tab's rows stay.
#[gpui_kit::test]
fn closing_tab_deletes_its_cache_rows(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().expect("temp dir");
    let mut h = open_workspace(cx, root.path(), Setup { seed: true, ..Setup::default() });
    let keep = h.quick_start();
    h.auto_keep(&keep);
    h.run_sql(&keep, "select 1 as one");
    let id = h.quick_start();
    h.auto_keep(&id);
    h.run_sql(&id, "select 1 as one");
    h.run_sql(&id, "select 2 as two");
    let prefix = format!("tab:{id}:");
    for _ in 0..800 {
        if keys_with_prefix(&mut h, &prefix) >= 2 {
            break;
        }
        h.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(keys_with_prefix(&mut h, &prefix) >= 2, "the runs were written");
    let workspace = h.workspace.clone();
    let close = id.clone();
    h.cx.update(|window, cx| {
        workspace.update(cx, |workspace, cx| workspace.request_close_tabs(vec![close], window, cx))
    });
    for _ in 0..800 {
        if keys_with_prefix(&mut h, &prefix) == 0 {
            break;
        }
        h.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(keys_with_prefix(&mut h, &prefix), 0, "the closed tab's rows are gone");
    assert!(keys_with_prefix(&mut h, &format!("tab:{keep}:")) >= 1, "the other tab's rows stay");
}

/// Seven tabs with a result each, opened and run one after the other.
fn seven_tabs_with_results(h: &mut Harness) -> Vec<String> {
    (0..7)
        .map(|n| {
            let id = h.quick_start();
            h.run_sql(&id, &format!("select {n} as n"));
            id
        })
        .collect()
}

/// `trimResultCache`: of the six background tabs at most `MAX_CACHED_RESULTS` (5) keep their result in memory;
/// the least recently used goes to the cache. The 128 MiB limit is the same selection
/// (`select_inactive_result_evictions`) over the results' bytes.
#[gpui_kit::test]
fn cross_tab_trim_keeps_five_and_128mib(cx: &mut TestAppContext) {
    use dbx_gpui::tabs::result_cache::{
        select_inactive_result_evictions, Residency, MAX_CACHED_RESULTS, MAX_CACHED_RESULT_BYTES,
    };
    let root = tempfile::tempdir().expect("temp dir");
    let mut h = open_workspace(cx, root.path(), Setup { seed: true, ..Setup::default() });
    let ids = seven_tabs_with_results(&mut h);
    wait_evicted(&mut h, &ids[0]);
    for id in &ids[1..] {
        assert!(h.first_cell(id).is_some(), "tab {id} keeps its result");
        assert!(!tab_evicted(&mut h, id));
    }
    assert!(h.cache_keys().contains(&format!("tab:{}:result", ids[0])));

    // The byte limit: three results of 50 MiB; the oldest goes although fewer than five are kept.
    let mib = 1024 * 1024;
    let entries: Vec<Residency> =
        (0..3).map(|n| Residency { id: format!("t{n}"), estimated_bytes: 50 * mib, accessed_at: n }).collect();
    assert_eq!(select_inactive_result_evictions(&entries, MAX_CACHED_RESULT_BYTES, MAX_CACHED_RESULTS), ["t0"]);
}

/// The tab in front is never trimmed: bringing the evicted tab back reads it, and the trim then evicts the
/// least recently used background tab instead.
#[gpui_kit::test]
fn active_tab_never_trimmed(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().expect("temp dir");
    let mut h = open_workspace(cx, root.path(), Setup { seed: true, ..Setup::default() });
    let ids = seven_tabs_with_results(&mut h);
    wait_evicted(&mut h, &ids[0]);
    h.activate(&ids[0]);
    wait_evicted(&mut h, &ids[1]);
    for _ in 0..800 {
        if h.first_cell(&ids[0]).is_some() {
            break;
        }
        h.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(h.first_cell(&ids[0]).as_deref(), Some("0"), "the tab in front has its result");
    assert!(!tab_evicted(&mut h, &ids[0]));
    let front = h.surface(&ids[0]);
    assert!(h.cx.update(|_, cx| front.read(cx).is_front()));
}
