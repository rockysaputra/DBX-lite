//! P3.5 Task 6: the `Source - name` query-tab mode over a real workspace (temp data dir, one local
//! SQLite connection `c1`). The save ports are fakes (`ObjectSourceTabPorts`): nothing reaches a
//! database, and the guard is scripted (proceed, refuse, or a failing statement). Written, not run
//! (Q8: tests run at Build 3).
//!
//! Vue: `stores/queryStore.ts` ("QS") `:165-173`, `:2518-2589`; `App.vue` ("APP") `:1798-1809`,
//! `:1854-1875`, `:1915-1922`, `:1952-1989`; `SidebarTreeRuntimeHost.vue` ("RH") `:2509-2554`.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use dbx_core::db::ObjectSourceKind;
use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::object_source::dialog::SavePortsFactory;
use dbx_gpui::object_source::service::{ObjectSourceSavePorts, SaveRequest, SourceOrigin};
use dbx_gpui::object_source::tab::{source_tab_title, SourceTabRequest, TabObjectSource, SOURCE_VIEW_KEY};
use dbx_gpui::query::executor::QueryTarget;
use dbx_gpui::query::guarded::Guarded;
use dbx_gpui::query::QuerySurface;
use dbx_gpui::services;
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::settings::SettingsStore;
use dbx_gpui::tabs::model::TabRecord;
use dbx_gpui::workspace::app_close::AppCloseHook;
use dbx_gpui::workspace::app_menu::CloseAction;
use dbx_gpui::workspace::object_source_tabs::ObjectSourceTabPorts;
use dbx_gpui::workspace::query_tabs::OpenQueryOptions;
use dbx_gpui::workspace::title_bar::Toast;
use dbx_gpui::workspace::Workspace;
use futures::future::{self, LocalBoxFuture};
use futures::FutureExt as _;
use gpui_kit::{px, size, AppContext as _, AsyncApp, Entity, Modifiers, TestAppContext, VisualTestContext};
use rusqlite::Connection;
use serde_json::{json, Value};

// ---------------------------------------------------------------------------- fakes

/// What the fake ports do and saw.
#[derive(Default)]
struct Script {
    /// The guard refuses (Esc on the production / read-only prompt).
    refuse: Cell<bool>,
    /// Every statement fails with this message.
    fail_with: RefCell<Option<String>>,
    requests: RefCell<Vec<SaveRequest>>,
    reviewed: RefCell<Vec<String>>,
    executed: RefCell<Vec<String>>,
}

struct FakePorts(Rc<Script>);

impl ObjectSourceSavePorts for FakePorts {
    fn run_guarded(
        &mut self,
        review_sql: String,
        execute: LocalBoxFuture<'static, Result<(), String>>,
    ) -> LocalBoxFuture<'static, Guarded<()>> {
        self.0.reviewed.borrow_mut().push(review_sql);
        if self.0.refuse.get() {
            return future::ready(Guarded::Cancelled).boxed_local();
        }
        async move {
            match execute.await {
                Ok(()) => Guarded::Done(()),
                Err(message) => Guarded::Failed(message),
            }
        }
        .boxed_local()
    }

    fn execute_statement(&self, sql: String) -> LocalBoxFuture<'static, Result<(), String>> {
        let script = self.0.clone();
        async move {
            script.executed.borrow_mut().push(sql);
            match script.fail_with.borrow().clone() {
                Some(message) => Err(message),
                None => Ok(()),
            }
        }
        .boxed_local()
    }

    fn execute_in_transaction(&self, statements: Vec<String>) -> LocalBoxFuture<'static, Result<(), String>> {
        let script = self.0.clone();
        async move {
            script.executed.borrow_mut().extend(statements);
            Ok(())
        }
        .boxed_local()
    }
}

// ---------------------------------------------------------------------------- harness

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

fn sqlite(file: &Path) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "c1", "name": "Conn c1", "db_type": "sqlite", "host": file.to_string_lossy(), "port": 0,
        "username": "", "password": "",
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
    script: Rc<Script>,
}

/// A workspace over `dir` with connection `c1`; `payload` seeds `app_state.open_tabs` (a restore).
fn open_workspace(cx: &mut TestAppContext, dir: &Path, payload: Option<Value>) -> Harness {
    cx.executor().allow_parking();
    let file = dir.join("c1.db");
    Connection::open(&file).unwrap().execute_batch("CREATE TABLE IF NOT EXISTS t(id integer);").unwrap();
    let services = services::open(AppPaths::at(dir.join("data"))).expect("services");
    block(services.connections().upsert(sqlite(&file))).expect("save connection");
    if let Some(payload) = &payload {
        block(services.storage.save_open_tabs_state(payload)).expect("seed the open-tabs row");
    }
    let rt = services::runtime().unwrap();
    let settings = SettingsStore::open(services.storage.clone(), rt).expect("settings");
    let mut editor_settings = EditorSettingsView::load(&services.storage, rt);
    // A quit asks about dirty query tabs instead of keeping their drafts (the quit case below).
    editor_settings.set_raw("appCloseUnsavedTabsMode", json!("prompt"));
    let script = Rc::new(Script::default());
    let ports_script = script.clone();
    let factory: SavePortsFactory =
        Rc::new(move |request: &SaveRequest, _: AsyncApp| -> Box<dyn ObjectSourceSavePorts> {
            ports_script.requests.borrow_mut().push(request.clone());
            Box::new(FakePorts(ports_script.clone()))
        });
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        dbx_gpui::editor::init(cx);
        cx.set_global(services);
        cx.set_global(settings);
        cx.set_global(editor_settings);
        cx.set_global(I18n::new(Locale::En));
        cx.set_global(ObjectSourceTabPorts(factory));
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
    let ready = workspace.clone();
    wait_until(&mut cx, |cx| cx.update(|_, cx| ready.read(cx).open_tabs_ready() && ready.read(cx).can_new_query()));
    Harness { workspace, cx, script }
}

fn target(schema: Option<&str>) -> QueryTarget {
    QueryTarget {
        connection_id: "c1".into(),
        database: "main".into(),
        schema: schema.map(str::to_string),
        catalog: None,
    }
}

fn view_source() -> TabObjectSource {
    TabObjectSource {
        schema: Some("main".into()),
        name: "v".into(),
        object_type: ObjectSourceKind::View,
        signature: None,
    }
}

/// What Task 7 builds for an editable view (`RH:2535-2546`).
fn view_request(sql: &str, origin: SourceOrigin) -> SourceTabRequest {
    SourceTabRequest {
        target: target(Some("main")),
        title: source_tab_title("v"),
        sql: sql.into(),
        object_source: Some(view_source()),
        origin,
    }
}

impl Harness {
    fn open_source(&mut self, request: SourceTabRequest) -> String {
        let workspace = self.workspace.clone();
        let id = self.cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.open_object_source_tab(request, window, cx))
        });
        self.cx.run_until_parked();
        id.expect("a tab")
    }

    fn tab(&mut self, id: &str) -> Option<TabRecord> {
        self.cx.update(|_, cx| self.workspace.read(cx).tab_store().read(cx).tab(id).cloned())
    }

    fn tab_count(&mut self) -> usize {
        self.cx.update(|_, cx| self.workspace.read(cx).tab_store().read(cx).tabs().len())
    }

    fn dirty(&mut self, id: &str) -> bool {
        self.cx.update(|_, cx| self.workspace.read(cx).tab_store().read(cx).is_dirty(id))
    }

    fn active(&mut self) -> Option<String> {
        self.cx.update(|_, cx| self.workspace.read(cx).tab_store().read(cx).active_tab_id().map(str::to_string))
    }

    fn surface(&mut self, id: &str) -> Entity<QuerySurface> {
        self.cx.update(|_, cx| self.workspace.read(cx).restored_query_surface(id)).expect("a query tab")
    }

    fn sql(&mut self, id: &str) -> String {
        let surface = self.surface(id);
        self.cx.update(|_, cx| surface.read(cx).sql(cx))
    }

    fn edit(&mut self, id: &str, sql: &str) {
        let surface = self.surface(id);
        self.cx.update(|window, cx| surface.update(cx, |surface, cx| surface.set_sql(sql, window, cx)));
        self.cx.run_until_parked();
    }

    fn plain_tab(&mut self, sql: &str) -> String {
        let workspace = self.workspace.clone();
        let sql = sql.to_string();
        let surface = self.cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.open_query_tab(target(None), Some(sql), None, window, cx))
        });
        self.cx.run_until_parked();
        self.cx.update(|_, cx| surface.read(cx).tab_id().to_string())
    }

    /// Mod+S (`saveSql`): what the binding calls.
    fn mod_s(&mut self) {
        let workspace = self.workspace.clone();
        self.cx.update(|window, cx| workspace.update(cx, |workspace, cx| workspace.save_active_sql(window, cx)));
        self.cx.run_until_parked();
    }

    fn toast(&mut self) -> Option<String> {
        self.cx.update(|_, cx| Toast::message(cx).map(|message| message.to_string()))
    }

    fn save_dialog_open(&mut self) -> bool {
        self.cx.update(|_, cx| self.workspace.read(cx).save_dialog().is_some())
    }

    fn close_confirm_open(&mut self) -> bool {
        self.cx.update(|_, cx| self.workspace.read(cx).close_confirm().is_some())
    }

    fn request_close(&mut self, ids: Vec<String>) {
        let workspace = self.workspace.clone();
        self.cx
            .update(|window, cx| workspace.update(cx, |workspace, cx| workspace.request_close_tabs(ids, window, cx)));
        self.cx.run_until_parked();
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.cx.run_until_parked();
    }

    fn library_files(&mut self) -> usize {
        self.cx.update(|_, cx| self.workspace.read(cx).saved_sql().read(cx).all_files().len())
    }

    fn executed(&self) -> Vec<String> {
        self.script.executed.borrow().clone()
    }

    fn reviewed(&self) -> usize {
        self.script.reviewed.borrow().len()
    }

    /// Waits until `attempts` saves reached the guard.
    fn wait_reviewed(&mut self, attempts: usize) {
        let script = self.script.clone();
        wait_until(&mut self.cx, |_| script.reviewed.borrow().len() >= attempts);
    }

    /// Waits until `attempts` saves reached the guard and the toast reads `text`.
    fn wait_toast(&mut self, attempts: usize, text: &str) {
        self.wait_reviewed(attempts);
        wait_until(&mut self.cx, |cx| cx.update(|_, cx| Toast::message(cx).is_some_and(|message| message == text)));
    }
}

// ---------------------------------------------------------------------------- open

/// `RH:2535-2546` → `openObjectSourceTab` → `createTab(.., { forceNew, sourceView })` + `setObjectSource`.
#[gpui_kit::test]
fn sidebar_editable_source_opens_tab_with_object_source(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, root.path(), None);
    let id = h.open_source(view_request("create view v as select 1", SourceOrigin::Sidebar));

    let tab = h.tab(&id).expect("the tab");
    assert_eq!(tab.title, "Source - v");
    assert!(tab.custom_title, "customTitle");
    assert_eq!(tab.schema.as_deref(), Some("main"));
    assert_eq!(tab.sql, "create view v as select 1");
    assert_eq!(tab.original_sql.as_deref(), Some("create view v as select 1"), "originalSql == sql");
    assert!(!h.dirty(&id), "a fresh source tab is clean");
    assert_eq!(tab.extra.get(SOURCE_VIEW_KEY), Some(&json!(true)));
    assert_eq!(tab.object_source(), Some(view_source()));
    assert_eq!(tab.extra.get("objectSource"), Some(&json!({ "schema": "main", "name": "v", "objectType": "VIEW" })));
    assert_eq!(h.active().as_deref(), Some(id.as_str()));
}

/// A read-only source (SEQUENCE, `RH:2531`) opens a plain `sourceView` tab: Mod+S is the normal save
/// flow (the Save SQL dialog), never the object save.
#[gpui_kit::test]
fn sidebar_read_only_source_opens_plain_tab(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, root.path(), None);
    let request = SourceTabRequest {
        target: target(Some("main")),
        title: source_tab_title("seq"),
        sql: "CREATE SEQUENCE seq START 1".into(),
        object_source: None,
        origin: SourceOrigin::Sidebar,
    };
    let first = h.open_source(request.clone());
    let tab = h.tab(&first).expect("the tab");
    assert!(tab.object_source().is_none() && !tab.has_object_source());
    assert_eq!(tab.extra.get(SOURCE_VIEW_KEY), Some(&json!(true)));
    assert_eq!(tab.title, "Source - seq");
    // `forceNew`: the same request opens a second tab.
    let second = h.open_source(request);
    assert_ne!(first, second);
    assert_eq!(h.tab_count(), 2);

    h.mod_s();
    assert!(h.save_dialog_open(), "the Save SQL dialog asks for a name");
    assert_eq!(h.reviewed(), 0, "no object save");
    assert!(h.script.requests.borrow().is_empty());
}

/// Review Focus 4: the editor path always opens a new tab (`APP:2573`), with `objectSource` when editable.
#[gpui_kit::test]
fn editor_origin_always_opens_new_tab(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, root.path(), None);
    let first = h.open_source(view_request("create view v as select 1", SourceOrigin::Editor));
    let second = h.open_source(view_request("create view v as select 1", SourceOrigin::Editor));
    assert_ne!(first, second);
    assert_eq!(h.tab_count(), 2);
    for id in [&first, &second] {
        let tab = h.tab(id).unwrap();
        assert_eq!(tab.object_source(), Some(view_source()));
        assert_eq!(tab.extra.get(SOURCE_VIEW_KEY), Some(&json!(true)));
    }
    assert_eq!(h.active().as_deref(), Some(second.as_str()));
}

/// Review Focus 5: `QS:2575-2583`. A clean tab takes the new source and stays clean; a dirty one keeps
/// its text. Both come to the front.
#[gpui_kit::test]
fn reopen_refreshes_only_a_clean_tab(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, root.path(), None);
    let id = h.open_source(view_request("create view v as select 1", SourceOrigin::Sidebar));

    // Clean: replaced and clean, focused again.
    let other = h.plain_tab("select 0");
    assert_eq!(h.active().as_deref(), Some(other.as_str()));
    let again = h.open_source(view_request("create view v as select 2", SourceOrigin::Sidebar));
    assert_eq!(again, id);
    assert_eq!(h.tab_count(), 2);
    assert_eq!(h.active().as_deref(), Some(id.as_str()));
    assert_eq!(h.sql(&id), "create view v as select 2");
    assert_eq!(h.tab(&id).unwrap().original_sql.as_deref(), Some("create view v as select 2"));
    assert!(!h.dirty(&id));

    // Dirty: the edit stays, still dirty, focused again.
    h.edit(&id, "create view v as select 3 -- mine");
    assert!(h.dirty(&id));
    let _ = h.plain_tab("select 0");
    let again = h.open_source(view_request("create view v as select 4", SourceOrigin::Sidebar));
    assert_eq!(again, id);
    assert_eq!(h.active().as_deref(), Some(id.as_str()));
    assert_eq!(h.sql(&id), "create view v as select 3 -- mine");
    assert!(h.dirty(&id));
    assert_eq!(h.tab(&id).unwrap().extra.get(SOURCE_VIEW_KEY), Some(&json!(true)));
}

// ---------------------------------------------------------------------------- save

/// Review Focus 5: Mod+S on a source tab saves the object (`APP:1919-1922`): no Save SQL dialog, the
/// toast `objects.sourceSaved`, the tab clean. The request takes the schemas of `APP:1962`, `:1974`.
#[gpui_kit::test]
fn mod_s_on_source_tab_saves_object(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, root.path(), None);
    let id = h.open_source(view_request("create view v as select 1", SourceOrigin::Sidebar));
    h.edit(&id, "create view v as select 2");
    assert!(h.dirty(&id));

    h.mod_s();
    h.wait_toast(1, "Source saved");
    assert!(!h.save_dialog_open());
    assert_eq!(h.toast().as_deref(), Some("Source saved"));
    assert!(!h.dirty(&id));
    assert_eq!(h.library_files(), 0, "nothing went to the SQL Library");

    let requests = h.script.requests.borrow().clone();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].source, "create view v as select 2");
    assert_eq!(requests[0].name, "v");
    assert_eq!(requests[0].object_type, ObjectSourceKind::View);
    assert_eq!(requests[0].build_schema, "main");
    assert_eq!(requests[0].exec_schema.as_deref(), Some("main"));
    assert_eq!(requests[0].database, "main");
    assert_eq!(requests[0].config.id, "c1");
    assert_eq!(h.executed().len(), 1, "the SQLite builder gives one statement");
    assert!(h.executed()[0].contains("select 2"));
}

/// `APP:1985-1987`: the failure toasts `objects.sourceSaveFailed` with the raw message (no PostgreSQL
/// hint, which is the dialog's), and the tab stays dirty. The 5000 ms duration is not observable here
/// (the toast keeps its duration private).
#[gpui_kit::test]
fn save_failure_toasts_without_hint(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, root.path(), None);
    *h.script.fail_with.borrow_mut() = Some("syntax error near select".into());
    let id = h.open_source(view_request("create view v as select 1", SourceOrigin::Sidebar));
    h.edit(&id, "create view v as selec 2");

    h.mod_s();
    h.wait_toast(1, "Failed to save source: syntax error near select");
    assert_eq!(h.toast().as_deref(), Some("Failed to save source: syntax error near select"));
    assert!(h.dirty(&id));
    assert!(!h.save_dialog_open());
}

/// Review Focus 2: a refused guard sends nothing, toasts nothing and keeps the tab dirty.
#[gpui_kit::test]
fn tab_save_declined_keeps_tab_dirty(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, root.path(), None);
    h.script.refuse.set(true);
    let id = h.open_source(view_request("create view v as select 1", SourceOrigin::Sidebar));
    h.edit(&id, "create view v as select 2");

    h.mod_s();
    h.wait_reviewed(1);
    assert_eq!(h.reviewed(), 1, "the guard was asked");
    assert!(h.executed().is_empty(), "nothing was sent");
    assert_eq!(h.toast(), None);
    assert!(h.dirty(&id));
    assert!(!h.save_dialog_open());
}

/// Review Focus 5: the unsaved-changes dialog's Save on a source tab (`APP:1870-1874`).
/// - Saved: the tab closes.
/// - Failed: the toast, the tab stays open and dirty, and the dialog does not come back (Vue's
///   `handleSaveTab` does not call `resumeCloseConfirm` here, unlike the library path).
/// - During a quit, a failure cancels the quit (`cancelPendingAppClose`); a later quit asks again
///   and, once saved, goes on.
#[gpui_kit::test]
fn close_prompt_save_runs_source_save(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, root.path(), None);

    // Saved → closes.
    let saved = h.open_source(view_request("create view v as select 1", SourceOrigin::Sidebar));
    h.edit(&saved, "create view v as select 2");
    h.request_close(vec![saved.clone()]);
    assert!(h.close_confirm_open());
    h.click("close-confirm-save");
    let workspace = h.workspace.clone();
    let closed = saved.clone();
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tab(&closed).is_none()));
    assert_eq!(h.toast().as_deref(), Some("Source saved"));
    assert_eq!(h.reviewed(), 1);
    assert_eq!(h.library_files(), 0);

    // Failed → stays open and dirty; no prompt again.
    *h.script.fail_with.borrow_mut() = Some("boom".into());
    let failing = h.open_source(view_request("create view v as select 1", SourceOrigin::Sidebar));
    h.edit(&failing, "create view v as select 3");
    h.request_close(vec![failing.clone()]);
    h.click("close-confirm-save");
    h.wait_toast(2, "Failed to save source: boom");
    assert_eq!(h.toast().as_deref(), Some("Failed to save source: boom"));
    assert!(h.tab(&failing).is_some());
    assert!(h.dirty(&failing));
    assert!(!h.close_confirm_open());
    // The close is over: a new close asks again.
    h.request_close(vec![failing.clone()]);
    assert!(h.close_confirm_open(), "the next close is not stuck behind the failed one");
    h.click("close-confirm-cancel");

    // A quit: the failure cancels it.
    let quit = Rc::new(Cell::new(None));
    let seen = quit.clone();
    h.cx.update(|_, cx| {
        cx.set_global(AppCloseHook(Rc::new(move |action: CloseAction, _: &mut gpui_kit::App| seen.set(Some(action)))))
    });
    let workspace = h.workspace.clone();
    h.cx.update(|window, cx| {
        workspace.update(cx, |workspace, cx| workspace.request_app_close(CloseAction::Quit, window, cx))
    });
    h.cx.run_until_parked();
    assert!(h.close_confirm_open());
    h.click("close-confirm-save");
    h.wait_reviewed(3);
    assert_eq!(quit.get(), None, "the failed save cancelled the quit");
    assert!(h.tab(&failing).is_some() && h.dirty(&failing));
    assert!(!h.close_confirm_open());

    // A later quit asks again; saved, the quit goes on (`completePendingTabSave`).
    *h.script.fail_with.borrow_mut() = None;
    h.cx.update(|window, cx| {
        workspace.update(cx, |workspace, cx| workspace.request_app_close(CloseAction::Quit, window, cx))
    });
    h.cx.run_until_parked();
    assert!(h.close_confirm_open(), "the cancelled quit left nothing pending");
    h.click("close-confirm-save");
    wait_until(&mut h.cx, |_| quit.get().is_some());
    assert_eq!(quit.get(), Some(CloseAction::Quit));
}

/// Review Focus 5: Save All stops at a source tab whose save fails (`APP:1809`) and asks again; the
/// plain tab after it is not saved to the library.
#[gpui_kit::test]
fn save_all_stops_at_failed_source_tab(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, root.path(), None);
    *h.script.fail_with.borrow_mut() = Some("boom".into());
    let source = h.open_source(view_request("create view v as select 1", SourceOrigin::Sidebar));
    h.edit(&source, "create view v as select 2");
    let plain = h.plain_tab("");
    h.edit(&plain, "select 42");

    h.request_close(vec![source.clone(), plain.clone()]);
    assert!(h.close_confirm_open());
    h.click("close-confirm-save-all");
    h.wait_toast(1, "Failed to save source: boom");
    let workspace = h.workspace.clone();
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| workspace.read(cx).close_confirm().is_some()));
    assert_eq!(h.toast().as_deref(), Some("Failed to save source: boom"));
    assert_eq!(h.tab_count(), 2, "nothing closed");
    assert!(h.dirty(&source) && h.dirty(&plain));
    assert_eq!(h.library_files(), 0, "the loop stopped before the plain tab");
    assert_eq!(h.reviewed(), 1);
}

/// Review Focus 5: a Tauri-written tab with `objectSource` restores as a query tab, and Mod+S still
/// saves the object.
#[gpui_kit::test]
fn restored_source_tab_still_saves_object(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let payload = json!({
        "tabs": [{
            "id": "src", "title": "Source - v", "customTitle": true, "connectionId": "c1", "database": "main",
            "schema": "main", "mode": "query", "sql": "create view v as select 2",
            "originalSql": "create view v as select 1", "sourceView": true,
            "objectSource": { "schema": "main", "name": "v", "objectType": "VIEW" },
        }],
        "activeTabId": "src",
    });
    let mut h = open_workspace(cx, root.path(), Some(payload));
    let tab = h.tab("src").expect("restored");
    assert_eq!(tab.object_source(), Some(view_source()));
    assert_eq!(tab.extra.get(SOURCE_VIEW_KEY), Some(&json!(true)));
    assert_eq!(h.active().as_deref(), Some("src"));
    assert!(h.dirty("src"));

    h.mod_s();
    h.wait_toast(1, "Source saved");
    assert!(!h.save_dialog_open());
    assert_eq!(h.toast().as_deref(), Some("Source saved"));
    assert_eq!(h.script.requests.borrow()[0].source, "create view v as select 2");
    assert!(!h.dirty("src"));
}

/// `setObjectSource` on a plain tab (P3.6 Create View): Mod+S then saves the object.
#[gpui_kit::test]
fn set_tab_object_source_makes_plain_tab_save_object(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, root.path(), None);
    let workspace = h.workspace.clone();
    let surface = h.cx.update(|window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.open_query_tab_with(
                target(Some("main")),
                Some("create view v as select 1".into()),
                Some("Create View".into()),
                OpenQueryOptions { force_new: true, source_view: false },
                window,
                cx,
            )
        })
    });
    h.cx.run_until_parked();
    let id = h.cx.update(|_, cx| surface.read(cx).tab_id().to_string());
    assert!(h.tab(&id).unwrap().extra.get(SOURCE_VIEW_KEY).is_none());
    h.cx.update(|_, cx| workspace.update(cx, |workspace, cx| workspace.set_tab_object_source(&id, view_source(), cx)));
    h.cx.run_until_parked();
    assert_eq!(h.tab(&id).unwrap().object_source(), Some(view_source()));

    h.mod_s();
    h.wait_toast(1, "Source saved");
    assert!(!h.save_dialog_open());
    assert_eq!(h.toast().as_deref(), Some("Source saved"));
    assert_eq!(h.script.requests.borrow()[0].source, "create view v as select 1");
}

/// `canSaveSqlTab` (`APP:1585`): a blank source tab has nothing to save; Mod+S does nothing.
#[gpui_kit::test]
fn blank_source_tab_is_not_saveable(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, root.path(), None);
    let id = h.open_source(view_request("  \n", SourceOrigin::Sidebar));
    let saveable = h.cx.update(|_, cx| h.workspace.read(cx).can_save_sql(&id, cx));
    assert!(!saveable);

    h.mod_s();
    h.cx.run_until_parked();
    assert!(!h.save_dialog_open());
    assert_eq!(h.toast(), None);
    assert!(h.script.requests.borrow().is_empty());
}
