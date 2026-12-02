//! P3.5 Task 3: the DDL tab of the structure editor (`TableStructureEditor.vue`, "TSE") through
//! P3.4's `DdlTabHook`: the fetch, the editable script and its preview, the echo guard (R8), the draft,
//! Refresh, Save, search and scroll, and the two workspace entries that land on it.
//!
//! The metadata backend, the apply ports, the DDL backend and the DDL store are fakes; the workspace
//! tests run on a temp data dir and a temp SQLite file. Nothing touches the owner's data or the
//! Keychain.
//!
//! Vue specs: `TableStructureEditor.ddlTab.spec.ts` ("DTS"), `…ddlTabLifecycle.spec.ts` ("DLS"),
//! `…ddlSearch.spec.ts` ("DSS"), `TableStructureEditor.primaryKey.spec.ts` ("PKS").

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use dbx_core::schema::TablePartitionStatus;
use dbx_core::types::{ColumnInfo, ConstraintInfo, ForeignKeyInfo, IndexInfo, QueryResult, TableInfo, TriggerInfo};
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connection_dialog::overlay::OverlayHost;
use dbx_gpui::connections::connect_flow::{PasswordAnswer, PasswordPrompter};
use dbx_gpui::ddl::cache::{DdlBackend, DdlCache, DdlStore, ObjectDdlRequest};
use dbx_gpui::ddl::structure_tab::{ddl_tab_factory, DdlTabHandle};
use dbx_gpui::ddl::view_dialog::DdlTestBackend;
use dbx_gpui::editor::commands::search_query::find_matches;
use dbx_gpui::editor::TextChanged;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::query::executor::Executor;
use dbx_gpui::query::guarded::Guarded;
use dbx_gpui::query::guards::{Clock, SystemClock};
use dbx_gpui::services;
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::settings::SettingsStore;
use dbx_gpui::structure::apply::{ApplyExec, StructureApplyPorts};
use dbx_gpui::structure::capabilities::TableInfoTab;
use dbx_gpui::structure::draft::ColumnDraft;
use dbx_gpui::structure::metadata::{StructureMetadataBackend, StructureTarget};
use dbx_gpui::structure::preview::StructureWarning;
use dbx_gpui::structure::runtime::{facet_cache, CoreApplyPorts};
use dbx_gpui::structure_editor::ddl_hook::{ddl_tab_available, DdlTabHook};
use dbx_gpui::structure_editor::state::EditorContext;
use dbx_gpui::structure_editor::surface::StructureTestBackend;
use dbx_gpui::structure_editor::tab::{structure_table_name, InitialTabRequest, StructureTabRequest};
use dbx_gpui::structure_editor::{StructureEditor, StructureEditorEvent};
use dbx_gpui::table_data::meta::TableMetaCache;
use dbx_gpui::table_data::open_policy::OpenMode;
use dbx_gpui::table_data::surface::TableDataSurface;
use dbx_gpui::tabs::model::TabMode;
use dbx_gpui::workspace::Workspace;
use futures::channel::oneshot;
use futures::future::{BoxFuture, LocalBoxFuture};
use futures::FutureExt as _;
use gpui_kit::{
    div, px, size, AppContext as _, Context, Entity, Focusable as _, IntoElement, Modifiers, ParentElement as _,
    Render, Styled as _, Task, TestAppContext, VisualTestContext, Window,
};
use rusqlite::Connection;
use serde_json::{json, Value};

// ---------------------------------------------------------------------------------------------
// Fakes
// ---------------------------------------------------------------------------------------------

const DDL: &str = "CREATE TABLE users (id int NOT NULL, email varchar(255), PRIMARY KEY (id))";

fn ok<T: 'static>(value: T) -> LocalBoxFuture<'static, Result<T, String>> {
    Box::pin(async move { Ok(value) })
}

fn column(name: &str, data_type: &str, primary: bool) -> ColumnInfo {
    serde_json::from_value(json!({
        "name": name, "data_type": data_type, "is_nullable": !primary, "column_default": null,
        "is_primary_key": primary, "extra": null, "comment": null, "numeric_precision": null,
        "numeric_scale": null, "character_maximum_length": null,
    }))
    .expect("column")
}

/// The metadata backend: two columns, a comment, an owner; every facet call counted.
#[derive(Default)]
struct MetaState {
    columns: Cell<usize>,
    comments: Cell<usize>,
    owners: Cell<usize>,
    comment: RefCell<String>,
}

struct FakeMeta(Rc<MetaState>);

fn bump(counter: &Cell<usize>) {
    counter.set(counter.get() + 1);
}

impl StructureMetadataBackend for FakeMeta {
    fn ensure_connected(&self, _: &str) -> LocalBoxFuture<'static, Result<(), String>> {
        ok(())
    }
    fn columns(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ColumnInfo>, String>> {
        bump(&self.0.columns);
        ok(vec![column("id", "int", true), column("email", "varchar(255)", false)])
    }
    fn indexes(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<IndexInfo>, String>> {
        ok(Vec::new())
    }
    fn foreign_keys(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ForeignKeyInfo>, String>> {
        ok(Vec::new())
    }
    fn constraints(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ConstraintInfo>, String>> {
        ok(Vec::new())
    }
    fn triggers(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TriggerInfo>, String>> {
        ok(Vec::new())
    }
    fn table_comment(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        bump(&self.0.comments);
        ok(Some(self.0.comment.borrow().clone()))
    }
    fn list_tables(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TableInfo>, String>> {
        ok(Vec::new())
    }
    fn table_owner(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        bump(&self.0.owners);
        ok(Some("app_user".to_string()))
    }
    fn partition_status(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<TablePartitionStatus, String>> {
        Box::pin(async { Err("no probe".to_string()) })
    }
    fn mysql_auto_increment(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        ok(None)
    }
    fn data_types(&self, _: &str, _: &str) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        ok(Vec::new())
    }
    fn query(
        &self,
        _: &str,
        _: &str,
        _: String,
        _: Option<usize>,
    ) -> LocalBoxFuture<'static, Result<QueryResult, String>> {
        Box::pin(async { Err("no query".to_string()) })
    }
}

/// A held DDL answer, released by the test.
enum Answer {
    Held(oneshot::Receiver<Result<String, String>>),
}

/// The DDL backend: `answer` unless a held answer is queued; every call counted.
struct DdlState {
    calls: Cell<usize>,
    answer: RefCell<Result<String, String>>,
    held: RefCell<VecDeque<Answer>>,
}

impl Default for DdlState {
    fn default() -> Self {
        Self { calls: Cell::new(0), answer: RefCell::new(Ok(DDL.to_string())), held: RefCell::default() }
    }
}

#[derive(Clone)]
struct FakeDdl(Rc<DdlState>);

impl FakeDdl {
    fn set(&self, answer: Result<&str, &str>) {
        *self.0.answer.borrow_mut() = answer.map(str::to_string).map_err(str::to_string);
    }

    fn hold(&self) -> oneshot::Sender<Result<String, String>> {
        let (tx, rx) = oneshot::channel();
        self.0.held.borrow_mut().push_back(Answer::Held(rx));
        tx
    }

    fn calls(&self) -> usize {
        self.0.calls.get()
    }
}

impl DdlBackend for FakeDdl {
    fn display_ddl(&self, _: &ObjectDdlRequest) -> LocalBoxFuture<'static, Result<String, String>> {
        let state = self.0.clone();
        Box::pin(async move {
            bump(&state.calls);
            let held = state.held.borrow_mut().pop_front();
            match held {
                Some(Answer::Held(rx)) => rx.await.unwrap_or_else(|_| Err("held answer dropped".to_string())),
                None => state.answer.borrow().clone(),
            }
        })
    }
}

/// The persisted tier: an in-memory map.
#[derive(Default)]
struct MemoryStore(Rc<RefCell<HashMap<String, Value>>>);

impl DdlStore for MemoryStore {
    fn load(&self, key: String) -> LocalBoxFuture<'static, Option<Value>> {
        let row = self.0.borrow().get(&key).cloned();
        Box::pin(async move { row })
    }
    fn save(&self, key: String, payload: Value) -> LocalBoxFuture<'static, ()> {
        self.0.borrow_mut().insert(key, payload);
        Box::pin(async {})
    }
    fn delete_prefix(&self, prefix: String) -> LocalBoxFuture<'static, ()> {
        self.0.borrow_mut().retain(|key, _| !key.starts_with(&prefix));
        Box::pin(async {})
    }
    fn now_ms(&self) -> i64 {
        1_700_000_000_000
    }
}

/// The apply ports: the guard proceeds and every batch is recorded.
#[derive(Default)]
struct PortsState {
    executed: RefCell<Vec<Vec<String>>>,
}

struct FakePorts(Rc<PortsState>);

impl StructureApplyPorts for FakePorts {
    fn run_guarded(
        &mut self,
        _: &StructureTarget,
        _: String,
        execute: LocalBoxFuture<'static, Result<ApplyExec, String>>,
    ) -> LocalBoxFuture<'static, Guarded<ApplyExec>> {
        Box::pin(async move {
            match execute.await {
                Ok(exec) => Guarded::Done(exec),
                Err(error) => Guarded::Failed(error),
            }
        })
    }
    fn list_invalid_indexes(&mut self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        ok(Vec::new())
    }
    fn execute_batch(
        &mut self,
        _: &StructureTarget,
        statements: Vec<String>,
        _: u64,
    ) -> LocalBoxFuture<'static, Result<Option<i64>, String>> {
        self.0.executed.borrow_mut().push(statements);
        ok(Some(0))
    }
    fn apply_sqlite(
        &mut self,
        t: &StructureTarget,
        _: dbx_core::table_structure_sql::TableStructureSqlOptions,
        _: String,
    ) -> LocalBoxFuture<'static, Result<Option<i64>, String>> {
        self.execute_batch(t, Vec::new(), 0)
    }
    fn record_history(&mut self, _: dbx_core::history::HistoryEntry) -> LocalBoxFuture<'static, ()> {
        Box::pin(async {})
    }
    fn invalidate_caches(&mut self, _: &StructureTarget) {}
    fn clock(&self) -> Rc<dyn Clock> {
        Rc::new(SystemClock)
    }
    fn translate(&self, key: &str, _: &[(&str, &str)]) -> String {
        key.to_string()
    }
}

// ---------------------------------------------------------------------------------------------
// Editor harness
// ---------------------------------------------------------------------------------------------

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

struct HostView {
    editor: Entity<StructureEditor>,
    overlay: Entity<OverlayHost>,
}

impl Render for HostView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.editor.clone()).child(self.overlay.clone())
    }
}

struct Options {
    db_type: &'static str,
    /// `""` = create mode.
    table: &'static str,
    initial_tab: Option<TableInfoTab>,
    settings: Vec<(&'static str, Value)>,
}

impl Default for Options {
    fn default() -> Self {
        Self { db_type: "mysql", table: "users", initial_tab: Some(TableInfoTab::Ddl), settings: Vec::new() }
    }
}

struct Shell {
    editor: Entity<StructureEditor>,
    cx: VisualTestContext,
    meta: Rc<MetaState>,
    ddl: FakeDdl,
    ports: Rc<PortsState>,
    drafts: Rc<RefCell<Vec<Value>>>,
}

/// An editor of `options.table` with the DDL hook installed, in a 1280x800 window.
fn open_shell(cx: &mut TestAppContext, options: Options) -> Shell {
    // The DDL is formatted on the `sql-format` thread, which wakes the load from outside the test
    // scheduler.
    cx.executor().allow_parking();
    let meta = Rc::new(MetaState::default());
    let ddl = FakeDdl(Rc::new(DdlState::default()));
    let ports = Rc::new(PortsState::default());
    let config: ConnectionConfig = serde_json::from_value(json!({
        "id": "c1", "name": "Main", "db_type": options.db_type, "host": "localhost", "port": 1,
        "username": "", "password": "",
    }))
    .expect("config");
    let target = StructureTarget::from_config(&config, "app", None, Some("public"), options.table);
    let ddl_port = ddl.clone();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        dbx_gpui::editor::init(cx);
        cx.set_global(I18n::new(Locale::En));
        let mut settings = EditorSettingsView::defaults();
        for (key, value) in &options.settings {
            settings.set_raw(key, value.clone());
        }
        cx.set_global(settings);
        let store: Rc<dyn DdlStore> = Rc::new(MemoryStore::default());
        cx.set_global(DdlCache::new(store, cx.foreground_executor().clone()));
        cx.set_global(DdlTestBackend(Rc::new(ddl_port)));
        cx.set_global(DdlTabHook(Some(ddl_tab_factory)));
    });
    let ctx = cx.update(|cx| EditorContext::new(target, config, ddl_tab_available(cx)));
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let backend: Rc<dyn StructureMetadataBackend> = Rc::new(FakeMeta(meta.clone()));
    let ports_state = ports.clone();
    let initial = InitialTabRequest::for_new_tab(options.initial_tab, None);
    let window = cx.add_window(move |window, cx| {
        let editor = cx.new(|cx| {
            StructureEditor::new_for_test(
                "s1".into(),
                ctx,
                initial,
                None,
                backend,
                Rc::new(move || Box::new(FakePorts(ports_state.clone())) as Box<dyn StructureApplyPorts>),
                window,
                cx,
            )
        });
        let overlay = OverlayHost::install(window, cx);
        *out.borrow_mut() = Some(editor.clone());
        let host = cx.new(|_| HostView { editor, overlay });
        gpui_kit::component::Root::new(host, window, cx)
    });
    let editor = slot.borrow_mut().take().expect("editor");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1280.), px(800.)));
    let drafts: Rc<RefCell<Vec<Value>>> = Rc::default();
    let sink = drafts.clone();
    cx.update(|_, cx| {
        cx.subscribe(&editor, move |_, event: &StructureEditorEvent, _| {
            if let StructureEditorEvent::DraftChanged(value) = event {
                sink.borrow_mut().push(value.clone());
            }
        })
        .detach();
    });
    Shell { editor, cx, meta, ddl, ports, drafts }
}

impl Shell {
    fn start(&mut self) {
        self.cx.update(|window, _| window.activate_window());
        let editor = self.editor.clone();
        self.cx.update(|window, cx| editor.update(cx, |editor, cx| editor.ensure_started(window, cx)));
        self.cx.run_until_parked();
    }

    fn wait(&mut self, mut done: impl FnMut(&StructureEditor) -> bool) {
        let editor = self.editor.clone();
        wait_until(&mut self.cx, |cx| cx.update(|_, cx| done(editor.read(cx))));
    }

    fn read<R>(&mut self, f: impl FnOnce(&StructureEditor, &gpui_kit::App) -> R) -> R {
        let editor = self.editor.clone();
        self.cx.update(|_, cx| f(editor.read(cx), cx))
    }

    fn update<R>(
        &mut self,
        f: impl FnOnce(&mut StructureEditor, &mut Window, &mut Context<StructureEditor>) -> R,
    ) -> R {
        let editor = self.editor.clone();
        let result = self.cx.update(|window, cx| editor.update(cx, |editor, cx| f(editor, window, cx)));
        self.cx.run_until_parked();
        result
    }

    fn advance(&mut self, millis: u64) {
        self.cx.executor().advance_clock(Duration::from_millis(millis));
        self.cx.run_until_parked();
    }

    fn handle(&mut self) -> DdlTabHandle {
        let editor = self.editor.clone();
        self.cx.update(|_, cx| DdlTabHandle::of(&editor, cx)).expect("the editor has a DDL tab")
    }

    fn has_handle(&mut self) -> bool {
        let editor = self.editor.clone();
        self.cx.update(|_, cx| DdlTabHandle::of(&editor, cx).is_some())
    }

    fn document(&mut self) -> Option<String> {
        let handle = self.handle();
        self.cx.update(|_, cx| handle.document(cx))
    }

    fn sql_editor(&mut self) -> Entity<dbx_gpui::editor::SqlEditor> {
        self.handle().editor().expect("the DDL editor is built")
    }

    /// The DDL landed and the visible tab shows it in an editor.
    fn wait_ddl_shown(&mut self) {
        let handle = self.handle();
        wait_until(&mut self.cx, |_| handle.is_fetched() && !handle.is_loading() && handle.editor().is_some());
    }

    fn set_tab(&mut self, tab: TableInfoTab) {
        self.update(|editor, window, cx| editor.set_active_tab(tab, window, cx));
    }

    /// The preview debounce runs and the preview settles.
    fn settle_preview(&mut self) {
        self.advance(300);
        self.wait(|editor| !editor.state().preview.pending && !editor.state().preview.loading);
    }

    /// A user edit: the script goes in, then a typed space at its start (the keystroke is what makes
    /// the editor report a change; `set_text` is silent).
    fn edit_ddl(&mut self, script: &str) {
        let editor = self.sql_editor();
        self.cx.update(|window, cx| {
            window.focus(&editor.focus_handle(cx), cx);
            editor.update(cx, |editor, cx| {
                editor.set_text(script, window, cx);
                editor.select(0..0, cx);
            });
        });
        self.cx.simulate_input(" ");
        self.cx.run_until_parked();
        self.settle_preview();
    }

    fn has(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.cx.run_until_parked();
    }

    /// Apply, then the post-save refresh.
    fn apply(&mut self) -> bool {
        let editor = self.editor.clone();
        let mut task: Task<bool> =
            self.cx.update(|window, cx| editor.update(cx, |editor, cx| editor.apply_changes(window, cx)));
        let mut result = None;
        wait_until(&mut self.cx, |_| {
            result = (&mut task).now_or_never();
            result.is_some()
        });
        result.expect("the apply finished")
    }

    fn last_draft(&self) -> Value {
        self.drafts.borrow().last().cloned().expect("a draft was sent")
    }
}

fn new_column(name: &str) -> ColumnDraft {
    serde_json::from_value(json!({
        "id": format!("new:{name}"), "name": name, "dataType": "int", "isNullable": true, "isPrimaryKey": false,
    }))
    .expect("column draft")
}

// ---------------------------------------------------------------------------------------------
// Strip and loads
// ---------------------------------------------------------------------------------------------

/// `TSE:4291`: with the hook the DDL trigger is drawn, first in the strip.
#[gpui_kit::test]
fn ddl_trigger_first_in_strip_with_hook(cx: &mut TestAppContext) {
    let mut s = open_shell(cx, Options { initial_tab: Some(TableInfoTab::Columns), ..Options::default() });
    s.start();
    s.wait(|editor| !editor.state().loading);
    let ddl = s.cx.debug_bounds("structure-tab-ddl").expect("the DDL trigger");
    let columns = s.cx.debug_bounds("structure-tab-columns").expect("the Columns trigger");
    assert!(ddl.left() < columns.left(), "DDL comes first: {ddl:?} {columns:?}");
}

/// `TSE:4291` (`!isCreateMode`): create mode has no DDL trigger and no DDL tab.
#[gpui_kit::test]
fn ddl_hidden_in_create_mode(cx: &mut TestAppContext) {
    let mut s = open_shell(cx, Options { table: "", initial_tab: None, ..Options::default() });
    s.start();
    assert!(!s.has("structure-tab-ddl"));
    assert!(s.has("structure-tab-columns"));
    assert!(!s.has_handle(), "no DDL tab is built in create mode");
}

/// `TSE:344` and the hook rule: create mode never asks for DDL, even when DDL is requested.
#[gpui_kit::test]
fn create_mode_never_loads_ddl(cx: &mut TestAppContext) {
    let mut s = open_shell(cx, Options { table: "", initial_tab: Some(TableInfoTab::Ddl), ..Options::default() });
    s.start();
    s.set_tab(TableInfoTab::Ddl);
    s.advance(500);
    assert_eq!(s.ddl.calls(), 0);
    assert_ne!(s.read(|editor, _| editor.active_tab()), TableInfoTab::Ddl);
}

/// `PKS:841`: the initial DDL tab loads the DDL once and only the comment and owner facets.
#[gpui_kit::test]
fn initial_ddl_tab_loads_ddl_comment_and_owner(cx: &mut TestAppContext) {
    let mut s = open_shell(cx, Options { db_type: "postgres", ..Options::default() });
    *s.meta.comment.borrow_mut() = "Application users".into();
    s.start();
    s.wait_ddl_shown();
    s.wait(|editor| editor.state().draft.table_comment == "Application users");
    assert_eq!(s.ddl.calls(), 1);
    assert_eq!(s.meta.columns.get(), 0, "no columns load");
    assert_eq!(s.meta.comments.get(), 1);
    assert_eq!(s.meta.owners.get(), 1);
    assert_eq!(s.read(|editor, _| editor.active_tab()), TableInfoTab::Ddl);
    assert!(s.document().expect("the document").to_lowercase().contains("create table"));
}

/// `PKS:928`: a structure tab opened elsewhere never loads DDL.
#[gpui_kit::test]
fn non_ddl_initial_tab_never_loads_ddl(cx: &mut TestAppContext) {
    let mut s = open_shell(cx, Options { initial_tab: Some(TableInfoTab::Columns), ..Options::default() });
    s.start();
    s.wait(|editor| !editor.state().loading && !editor.state().secondary.any());
    s.advance(500);
    assert_eq!(s.ddl.calls(), 0);
    assert!(!s.handle().is_fetched());
}

/// `DTS:405`, `DLS:255`: leaving and revisiting shows the DDL again without a second load.
#[gpui_kit::test]
fn revisit_uses_cached_ddl_without_refetch(cx: &mut TestAppContext) {
    let mut s = open_shell(cx, Options::default());
    s.start();
    s.wait_ddl_shown();
    s.set_tab(TableInfoTab::Columns);
    assert!(s.handle().editor().is_none(), "the editor goes with the tab (TSE:4096)");
    s.set_tab(TableInfoTab::Ddl);
    s.wait_ddl_shown();
    assert!(s.document().unwrap().to_lowercase().contains("create table"));
    assert_eq!(s.ddl.calls(), 1);
}

/// `TSE:349`: the tab formats the DDL but keeps its quotes, whatever `generateSqlQuoteIdentifiers` says.
#[gpui_kit::test]
fn ddl_tab_formats_without_omitting_quotes(cx: &mut TestAppContext) {
    let mut s = open_shell(
        cx,
        Options {
            db_type: "postgres",
            settings: vec![("generateSqlQuoteIdentifiers", json!(false))],
            ..Options::default()
        },
    );
    s.ddl.set(Ok("CREATE TABLE \"users\" (\"id\" integer NOT NULL)"));
    s.start();
    s.wait_ddl_shown();
    let document = s.document().unwrap();
    assert!(document.contains("\"users\""), "{document}");
    assert_eq!(s.handle().edit().content, document);
}

/// `TSE:191-195`: an empty DDL shows the read-only placeholder; a loaded DDL turns the same tab
/// editable.
#[gpui_kit::test]
fn ddl_editable_only_for_existing_table_with_content(cx: &mut TestAppContext) {
    let mut s = open_shell(cx, Options::default());
    s.ddl.set(Ok(""));
    s.start();
    s.wait_ddl_shown();
    assert_eq!(s.document().as_deref(), Some("No records"));
    let editor = s.sql_editor();
    assert!(s.cx.update(|_, cx| editor.read(cx).is_read_only()), "no DDL, read-only");
    assert!(!s.has("structure-ddl-toolbar"), "no DDL, no floating bar");

    s.ddl.set(Ok(DDL));
    s.update(|editor, window, cx| editor.reload_from_database(window, cx));
    s.wait_ddl_shown();
    let editor = s.sql_editor();
    assert!(!s.cx.update(|_, cx| editor.read(cx).is_read_only()), "a loaded DDL is editable");
    assert!(s.has("structure-ddl-toolbar"));
    assert!(s.has("structure-ddl-copy"));
    assert!(!s.has("structure-ddl-reset"), "Reset only while dirty");
}

/// `TSE:351-353`: a failed load shows `-- Error: <msg>` and counts as fetched. Vue makes that text
/// editable (`ddlEditingEnabled` only asks for a non-blank `ddlContent`); the tab does the same.
#[gpui_kit::test]
fn load_error_shows_error_comment(cx: &mut TestAppContext) {
    let mut s = open_shell(cx, Options::default());
    s.ddl.set(Err("permission denied"));
    s.start();
    s.wait_ddl_shown();
    assert_eq!(s.document().as_deref(), Some("-- Error: permission denied"));
    assert!(s.handle().is_fetched());
    assert_eq!(s.handle().edit().draft, None);
    let editor = s.sql_editor();
    assert!(!s.cx.update(|_, cx| editor.read(cx).is_read_only()));
}

// ---------------------------------------------------------------------------------------------
// The script (Review Focus 3)
// ---------------------------------------------------------------------------------------------

/// Review Focus 3, R8: the tab's own document writes (the load, a forced refetch, a reset, and a
/// late `TextChanged` echo of them) never become a draft.
#[gpui_kit::test]
fn own_document_writes_do_not_create_a_draft(cx: &mut TestAppContext) {
    let mut s = open_shell(cx, Options::default());
    s.start();
    s.wait_ddl_shown();
    // An echo of the load's write.
    let editor = s.sql_editor();
    s.cx.update(|_, cx| editor.update(cx, |_, cx| cx.emit(TextChanged)));
    s.cx.run_until_parked();
    assert_eq!(s.handle().edit().draft, None);
    assert_eq!(s.read(|editor, _| editor.state().ddl.draft.clone()), None);

    // A forced refetch (Refresh).
    s.update(|editor, window, cx| editor.reload_from_database(window, cx));
    s.wait_ddl_shown();
    let editor = s.sql_editor();
    s.cx.update(|_, cx| editor.update(cx, |_, cx| cx.emit(TextChanged)));
    s.cx.run_until_parked();
    assert_eq!(s.handle().edit().draft, None);

    // A reset after a real edit.
    s.edit_ddl("ALTER TABLE users ADD COLUMN nickname int;");
    assert!(s.handle().edit().draft.is_some());
    s.click("structure-ddl-reset");
    let editor = s.sql_editor();
    s.cx.update(|_, cx| editor.update(cx, |_, cx| cx.emit(TextChanged)));
    s.cx.run_until_parked();
    assert_eq!(s.handle().edit().draft, None);
    assert_eq!(s.read(|editor, _| editor.state().ddl.draft.clone()), None);
    assert!(s.drafts.borrow().last().is_some_and(|draft| draft.get("ddlDraft").is_none()));
}

/// `DTS:423`: the edited script runs as the previewed batch, statement by statement; the structure
/// builder adds nothing.
#[gpui_kit::test]
fn edited_script_runs_as_previewed_batch(cx: &mut TestAppContext) {
    let mut s = open_shell(cx, Options::default());
    s.start();
    s.wait_ddl_shown();
    s.edit_ddl(
        "ALTER TABLE `users` ADD COLUMN `nickname` varchar(64);\nALTER TABLE `users` ADD INDEX `idx_email` (`email`);",
    );
    let expected = vec![
        "ALTER TABLE `users` ADD COLUMN `nickname` varchar(64)".to_string(),
        "ALTER TABLE `users` ADD INDEX `idx_email` (`email`)".to_string(),
    ];
    assert_eq!(s.read(|editor, _| editor.state().preview.statements.clone()), expected);
    assert!(s.read(|editor, _| editor.can_apply()));
    assert!(s.apply());
    assert_eq!(*s.ports.executed.borrow(), vec![expected]);
}

/// `DTS:440`: the script is in the draft with its baseline, the draft is dirty and the strip dot shows.
#[gpui_kit::test]
fn edited_script_marks_draft_dirty_with_content(cx: &mut TestAppContext) {
    let mut s = open_shell(cx, Options::default());
    s.start();
    s.wait_ddl_shown();
    assert!(!s.has("structure-ddl-dirty"));
    s.edit_ddl("ALTER TABLE `users` ADD COLUMN `nickname` varchar(64);");
    let draft = s.last_draft();
    assert!(draft["ddlDraft"].as_str().unwrap().contains("ADD COLUMN `nickname`"), "{draft}");
    assert_eq!(draft["dirty"], json!(true));
    assert!(draft["ddlContent"].as_str().unwrap().to_lowercase().contains("create table"), "{draft}");
    assert!(s.has("structure-ddl-dirty"));
    assert!(s.has("structure-ddl-reset"));
}

/// Review Focus 3, `DTS:452`: Reset brings the database DDL back and the preview has nothing to run.
#[gpui_kit::test]
fn reset_restores_database_ddl(cx: &mut TestAppContext) {
    let mut s = open_shell(cx, Options::default());
    s.start();
    s.wait_ddl_shown();
    let content = s.handle().edit().content;
    s.edit_ddl("DROP TABLE `users`;");
    assert!(s.has("structure-ddl-dirty"));
    s.click("structure-ddl-reset");
    s.settle_preview();
    assert_eq!(s.document().as_deref(), Some(content.as_str()));
    assert!(s.read(|editor, _| editor.state().preview.statements.is_empty()));
    assert!(s.read(|editor, _| editor.state().preview.warnings.is_empty()));
    assert!(!s.read(|editor, _| editor.can_apply()));
    assert!(!s.has("structure-ddl-dirty"));
    assert!(!s.has("structure-ddl-reset"));
}

/// Review Focus 3, `DTS:465`: a script with a structure edit pending is refused and runs nothing.
#[gpui_kit::test]
fn conflict_with_structure_edits_blocks_apply(cx: &mut TestAppContext) {
    let mut s = open_shell(cx, Options { initial_tab: Some(TableInfoTab::Columns), ..Options::default() });
    s.start();
    s.wait(|editor| !editor.state().loading && !editor.state().secondary.any());
    let column = new_column("nickname");
    s.update(|editor, window, cx| editor.update_draft(|draft| draft.columns.push(column), window, cx));
    s.set_tab(TableInfoTab::Ddl);
    s.wait_ddl_shown();
    s.edit_ddl("ALTER TABLE `users` ADD COLUMN `nickname` varchar(64);");
    let warnings = s.read(|editor, _| editor.state().preview.warnings.clone());
    assert_eq!(warnings, vec![StructureWarning::Key("structureEditor.ddlEditConflictsWithStructure")]);
    assert!(!s.read(|editor, _| editor.can_apply()));
    assert!(!s.apply());
    assert!(s.ports.executed.borrow().is_empty());
}

// ---------------------------------------------------------------------------------------------
// Lifecycle
// ---------------------------------------------------------------------------------------------

/// `DLS:288`: a DDL answer that lands after the user moved on does not start the Columns load again.
#[gpui_kit::test]
fn stale_ddl_result_does_not_restart_metadata_load(cx: &mut TestAppContext) {
    let mut s = open_shell(cx, Options { initial_tab: Some(TableInfoTab::Triggers), ..Options::default() });
    s.start();
    s.wait(|editor| !editor.state().loading && !editor.state().secondary.any());
    let release = s.ddl.hold();
    s.set_tab(TableInfoTab::Ddl);
    assert_eq!(s.ddl.calls(), 1);
    s.set_tab(TableInfoTab::Columns);
    s.wait(|editor| !editor.state().loading && !editor.state().secondary.any());
    let columns_before = s.meta.columns.get();
    release.send(Ok(DDL.to_string())).unwrap();
    // The landed DDL is formatted on the `sql-format` thread before it is stored.
    let handle = s.handle();
    wait_until(&mut s.cx, |_| handle.is_fetched());
    assert_eq!(s.meta.columns.get(), columns_before);
    assert!(s.handle().is_fetched(), "the answer still landed");
    assert!(s.handle().editor().is_none(), "the hidden tab builds no editor");
}

/// `DLS:323`: Refresh on the DDL tab forces the DDL and the comment and shows the new DDL.
#[gpui_kit::test]
fn refresh_on_ddl_tab_forces_ddl_and_comment(cx: &mut TestAppContext) {
    let mut s = open_shell(cx, Options::default());
    *s.meta.comment.borrow_mut() = "Old comment".into();
    s.start();
    s.wait_ddl_shown();
    s.wait(|editor| editor.state().draft.table_comment == "Old comment");
    assert_eq!(s.meta.comments.get(), 1);

    *s.meta.comment.borrow_mut() = "Updated comment".into();
    s.ddl.set(Ok("CREATE TABLE users (id bigint, name text)"));
    s.update(|editor, window, cx| editor.reload_from_database(window, cx));
    s.wait(|editor| editor.state().draft.table_comment == "Updated comment");
    s.wait_ddl_shown();
    assert!(s.document().unwrap().contains("name text"));
    assert_eq!(s.meta.comments.get(), 2, "the cached comment was bypassed");
    assert_eq!(s.ddl.calls(), 2);
}

/// `TSE:1870-1879`: Refresh from another tab keeps the DDL as it was (`ddlFetched` stays), so going
/// back shows it without a load.
#[gpui_kit::test]
fn refresh_elsewhere_keeps_stale_ddl_until_reopen(cx: &mut TestAppContext) {
    let mut s = open_shell(cx, Options::default());
    s.start();
    s.wait_ddl_shown();
    let before = s.document().unwrap();
    s.set_tab(TableInfoTab::Columns);
    s.wait(|editor| !editor.state().loading && !editor.state().secondary.any());
    s.ddl.set(Ok("CREATE TABLE users (id bigint, name text)"));
    s.update(|editor, window, cx| editor.reload_from_database(window, cx));
    s.wait(|editor| !editor.state().loading && !editor.state().secondary.any());
    s.set_tab(TableInfoTab::Ddl);
    s.wait_ddl_shown();
    assert_eq!(s.document().unwrap(), before);
    assert_eq!(s.ddl.calls(), 1);
}

/// `TSE:3755-3757`, `:2328`: a save drops the script and the DDL; on the DDL tab the DDL loads again
/// once the post-save refresh ended.
#[gpui_kit::test]
fn save_resets_ddl_and_refetches_when_active(cx: &mut TestAppContext) {
    let mut s = open_shell(cx, Options::default());
    s.start();
    s.wait_ddl_shown();
    s.edit_ddl("ALTER TABLE `users` ADD COLUMN `nickname` varchar(64);");
    s.ddl.set(Ok("CREATE TABLE users (id int, nickname varchar(64))"));
    assert!(s.apply());
    let handle = s.handle();
    wait_until(&mut s.cx, |_| handle.is_fetched() && !handle.is_loading() && handle.editor().is_some());
    assert_eq!(s.ddl.calls(), 2);
    assert_eq!(handle.edit().draft, None);
    assert!(s.document().unwrap().contains("nickname"));
    assert_eq!(s.read(|editor, _| editor.state().ddl.draft.clone()), None);
    assert!(!s.has("structure-ddl-dirty"));
}

/// The password prompt of the cache test: every request is cancelled.
struct NoPrompt;

impl PasswordPrompter for NoPrompt {
    fn request(&self, _: String, _: String) -> BoxFuture<'static, Option<PasswordAnswer>> {
        Box::pin(async { None })
    }
}

/// Task 1's hook in `CoreApplyPorts::invalidate_caches` (`TSE:3747`): a save drops the table's DDL
/// entry, so the next read goes to the backend.
#[gpui_kit::test]
fn save_invalidates_ddl_cache_entry(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let services = services::open(AppPaths::at(dir.path().join("data"))).expect("services");
    let config: ConnectionConfig = serde_json::from_value(json!({
        "id": "c1", "name": "Main", "db_type": "mysql", "host": "localhost", "port": 1,
        "username": "", "password": "",
    }))
    .expect("config");
    let target = StructureTarget::from_config(&config, "app", None, Some("public"), "users");
    let request = ObjectDdlRequest::for_structure_target(&target);
    let ddl = FakeDdl(Rc::new(DdlState::default()));
    let cache = cx.update(|cx| {
        let store: Rc<dyn DdlStore> = Rc::new(MemoryStore::default());
        let cache = DdlCache::new(store, cx.foreground_executor().clone());
        cx.set_global(cache.clone());
        cache
    });
    let load = |cx: &mut TestAppContext| {
        let (cache, request, backend) = (cache.clone(), request.clone(), Rc::new(ddl.clone()) as Rc<dyn DdlBackend>);
        let task = cx.update(|cx| cx.spawn(async move |_| cache.load(&request, false, backend).await));
        cx.run_until_parked();
        task.now_or_never().expect("the load finished").expect("a DDL")
    };
    load(cx);
    load(cx);
    assert_eq!(ddl.calls(), 1, "the second read is served by the cache");

    let executor = Executor::from_services(&services, Arc::new(NoPrompt));
    let facets = cx.update(|cx| facet_cache(cx));
    let mut ports = CoreApplyPorts::new(executor, config, TableMetaCache::new(), facets, cx.to_async());
    ports.invalidate_caches(&target);
    cx.run_until_parked();
    load(cx);
    assert_eq!(ddl.calls(), 2, "the invalidated entry is loaded again");
}

// ---------------------------------------------------------------------------------------------
// Search and scroll
// ---------------------------------------------------------------------------------------------

const SEARCH_DDL: &str =
    "CREATE TABLE users (\n  id BIGINT,\n  username VARCHAR(255),\n  email VARCHAR(255),\n  created_at DATETIME\n)";

/// `DSS:104`, `TSE:3149`: Mod+F on the DDL tab opens the editor's search.
#[gpui_kit::test]
fn mod_f_on_ddl_tab_opens_search(cx: &mut TestAppContext) {
    let mut s = open_shell(cx, Options::default());
    s.ddl.set(Ok(SEARCH_DDL));
    s.start();
    s.wait_ddl_shown();
    let editor = s.sql_editor();
    assert!(!s.cx.update(|_, cx| editor.read(cx).search_open()));
    assert!(s.update(|editor, window, cx| editor.focus_search(window, cx)));
    assert!(s.cx.update(|_, cx| editor.read(cx).search_open()));
    // The floating bar hides while the search is open (`TSE:5148`).
    assert!(!s.has("structure-ddl-toolbar"));
}

/// `DSS:119`: the search finds both `VARCHAR`s and changes nothing in the document. (DSS mounts a
/// read-only editor; the tab's editor is editable once the DDL loaded, `TSE:195`.)
#[gpui_kit::test]
fn search_finds_both_matches_without_editing(cx: &mut TestAppContext) {
    let mut s = open_shell(cx, Options::default());
    s.ddl.set(Ok(SEARCH_DDL));
    s.start();
    s.wait_ddl_shown();
    let before = s.document().unwrap();
    s.update(|editor, window, cx| editor.focus_search(window, cx));
    s.cx.simulate_input("VARCHAR");
    s.advance(500);
    let editor = s.sql_editor();
    let matches = s.cx.update(|_, cx| {
        let editor = editor.read(cx);
        find_matches(&editor.text(cx), &editor.search_query(cx), 1000).expect("a valid query").len()
    });
    assert_eq!(matches, 2);
    s.cx.simulate_keystrokes("enter");
    s.cx.run_until_parked();
    let selected = s.cx.update(|_, cx| editor.read(cx).selected_text(cx));
    assert!(selected.eq_ignore_ascii_case("varchar"), "{selected}");
    assert_eq!(s.document().unwrap(), before);
    assert_eq!(s.handle().edit().draft, None);
}

/// `DSS:134`: Escape closes the search; Mod+A then selects the whole document.
#[gpui_kit::test]
fn escape_and_select_all_in_ddl_editor(cx: &mut TestAppContext) {
    let mut s = open_shell(cx, Options::default());
    s.ddl.set(Ok(SEARCH_DDL));
    s.start();
    s.wait_ddl_shown();
    s.update(|editor, window, cx| editor.focus_search(window, cx));
    s.cx.simulate_input("VARCHAR");
    s.advance(500);
    let editor = s.sql_editor();
    s.cx.simulate_keystrokes("escape");
    s.cx.run_until_parked();
    assert!(!s.cx.update(|_, cx| editor.read(cx).search_open()));
    s.cx.simulate_keystrokes("secondary-a");
    s.cx.run_until_parked();
    let (selection, len) = s.cx.update(|_, cx| (editor.read(cx).selection(cx), editor.read(cx).text(cx).len()));
    assert_eq!(selection, 0..len);
}

/// `TSE:1341-1343`: the DDL editor's viewport survives a tab switch and goes into the draft.
#[gpui_kit::test]
fn scroll_position_restored_for_ddl_tab(cx: &mut TestAppContext) {
    let mut s = open_shell(cx, Options::default());
    let columns: Vec<String> = (0..200).map(|i| format!("  c{i} int")).collect();
    let long = format!("CREATE TABLE users (\n{}\n)", columns.join(",\n"));
    s.ddl.set(Ok(&long));
    s.start();
    s.wait_ddl_shown();
    let editor = s.sql_editor();
    s.cx.update(|_, cx| editor.update(cx, |editor, cx| editor.set_viewport(300., 0., cx)));
    s.cx.run_until_parked();
    wait_until(&mut s.cx, |cx| cx.update(|_, cx| (editor.read(cx).viewport(cx).0 - 300.).abs() < 1.));

    s.set_tab(TableInfoTab::Columns);
    s.wait(|editor| !editor.state().loading && !editor.state().secondary.any());
    let saved = s.read(|editor, _| editor.saved_scroll(TableInfoTab::Ddl)).expect("the DDL viewport is in the draft");
    assert!((saved.scroll_top - 300.).abs() < 1., "{saved:?}");

    s.set_tab(TableInfoTab::Ddl);
    s.wait_ddl_shown();
    let rebuilt = s.sql_editor();
    assert_ne!(rebuilt.entity_id(), editor.entity_id(), "a new editor");
    wait_until(&mut s.cx, |cx| cx.update(|_, cx| (rebuilt.read(cx).viewport(cx).0 - 300.).abs() < 1.));
}

// ---------------------------------------------------------------------------------------------
// Workspace entries
// ---------------------------------------------------------------------------------------------

struct Harness {
    workspace: Entity<Workspace>,
    cx: VisualTestContext,
    ddl: FakeDdl,
}

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

/// A workspace over the temp data dir `dir` with `ddl::install` run: `c1` is SQLite on `dir/c1.db`
/// (table `users`); the structure metadata, apply ports and DDL backend are fakes.
fn open_workspace(cx: &mut TestAppContext, dir: &Path) -> Harness {
    cx.executor().allow_parking();
    let file = dir.join("c1.db");
    Connection::open(&file).unwrap().execute_batch("CREATE TABLE users(id integer primary key, name text);").unwrap();
    let services = services::open(AppPaths::at(dir.join("data"))).expect("services");
    let sqlite: ConnectionConfig = serde_json::from_value(json!({
        "id": "c1", "name": "Conn c1", "db_type": "sqlite", "host": file.to_string_lossy(), "port": 0,
        "username": "", "password": "",
    }))
    .expect("config");
    block(services.connections().upsert(sqlite)).expect("save c1");
    let rt = services::runtime().unwrap();
    let settings = SettingsStore::open(services.storage.clone(), rt).expect("settings");
    let editor_settings = EditorSettingsView::load(&services.storage, rt);
    let meta = Rc::new(MetaState::default());
    let ports = Rc::new(PortsState::default());
    let ddl = FakeDdl(Rc::new(DdlState::default()));
    let ddl_port = ddl.clone();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        dbx_gpui::editor::init(cx);
        dbx_gpui::ddl::install(&services, cx);
        cx.set_global(services);
        cx.set_global(settings);
        cx.set_global(editor_settings);
        cx.set_global(I18n::new(Locale::En));
        cx.set_global(TableMetaCache::new());
        cx.set_global(StructureTestBackend {
            backend: Rc::new(FakeMeta(meta)),
            ports: Rc::new(move || Box::new(FakePorts(ports.clone())) as Box<dyn StructureApplyPorts>),
        });
        cx.set_global(DdlTestBackend(Rc::new(ddl_port)));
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
    wait_until(&mut cx, |cx| {
        cx.update(|_, cx| ready.read(cx).connections_loaded() && ready.read(cx).open_tabs_ready())
    });
    Harness { workspace, cx, ddl }
}

impl Harness {
    fn structure_tabs(&mut self) -> Vec<(String, String)> {
        self.cx.update(|_, cx| {
            self.workspace
                .read(cx)
                .tab_store()
                .read(cx)
                .tabs()
                .iter()
                .filter(|tab| tab.mode == TabMode::Structure)
                .map(|tab| (tab.id.clone(), structure_table_name(tab).to_string()))
                .collect()
        })
    }

    fn editor(&mut self, id: &str) -> Entity<StructureEditor> {
        self.cx.update(|_, cx| self.workspace.read(cx).structure_editor(id)).expect("a structure editor")
    }

    /// The editor's DDL tab shows the loaded DDL.
    fn wait_ddl(&mut self, editor: &Entity<StructureEditor>) -> DdlTabHandle {
        let handle = self.cx.update(|_, cx| DdlTabHandle::of(editor, cx)).expect("the editor has a DDL tab");
        let probe = handle.clone();
        wait_until(&mut self.cx, |_| probe.is_fetched() && !probe.is_loading() && probe.editor().is_some());
        handle
    }
}

/// `DG:10747-10750`: the grid shortcut opens on `tableInfoActiveTab`, whose default `ddl` is the DDL
/// tab now that the hook is installed (P3.4's `grid_shortcut_default_ddl_tab_opens_columns` covers the
/// editor without the hook).
#[gpui_kit::test]
fn grid_shortcut_default_opens_ddl_tab(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path());
    let mut node = dbx_gpui::sidebar::node::TreeNode::new(
        "c1:main:__tables:users",
        "users",
        dbx_gpui::sidebar::node::NodeType::Table,
    );
    node.connection_id = Some("c1".into());
    node.database = Some("main".into());
    let workspace = h.workspace.clone();
    h.cx.update(|window, cx| {
        workspace.update(cx, |workspace, cx| workspace.open_table_data(node, OpenMode::NewTab, window, cx))
    });
    let surface: Entity<TableDataSurface> =
        h.cx.update(|_, cx| workspace.read(cx).active_data_surface(cx)).expect("the data tab is in front");
    let loaded = surface.clone();
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| loaded.read(cx).grid().is_some()));
    let grid = h.cx.update(|_, cx| surface.read(cx).grid().cloned()).expect("a grid");
    h.cx.update(|window, cx| {
        let focus = grid.focus_handle(cx);
        window.focus(&focus, cx);
    });
    h.cx.simulate_keystrokes("secondary-shift-d");
    h.cx.run_until_parked();
    let tabs = h.structure_tabs();
    assert_eq!(tabs.len(), 1, "the shortcut opened the table's structure tab");
    let editor = h.editor(&tabs[0].0);
    assert_eq!(h.cx.update(|_, cx| editor.read(cx).active_tab()), TableInfoTab::Ddl);
    h.wait_ddl(&editor);
    assert_eq!(h.ddl.calls(), 1);
}

/// R6 (E10's target): `open_table_structure(.., initial_tab: Some(Ddl))` lands on the DDL tab with the
/// DDL loaded.
#[gpui_kit::test]
fn open_with_initial_ddl_tab_lands_on_ddl(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path());
    let request = StructureTabRequest {
        connection_id: "c1".into(),
        database: "main".into(),
        schema: None,
        catalog: None,
        table_name: "users".into(),
        initial_tab: Some(TableInfoTab::Ddl),
        initial_target: None,
    };
    let workspace = h.workspace.clone();
    let id = h
        .cx
        .update(|window, cx| workspace.update(cx, |workspace, cx| workspace.open_table_structure(request, window, cx)))
        .expect("the structure tab opened");
    h.cx.run_until_parked();
    let editor = h.editor(&id);
    assert_eq!(h.cx.update(|_, cx| editor.read(cx).active_tab()), TableInfoTab::Ddl);
    let handle = h.wait_ddl(&editor);
    let document = h.cx.update(|_, cx| handle.document(cx)).unwrap();
    assert!(document.to_lowercase().contains("create table"), "{document}");
}
