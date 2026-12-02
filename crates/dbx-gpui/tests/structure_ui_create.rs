//! P3.4 Task 8: create-table mode and the SQLite specifics of the structure editor
//! (`TableStructureEditor.vue`, "TSE"). The metadata backend, the SQLite rebuild preview and the apply
//! ports are fakes (`StructureEditor::new_for_test`, `set_preview_backend`); nothing here touches the
//! owner's data or the Keychain.
//!
//! Vue: `TSE:1119-1122` (`isCreateMode`, `usesSqliteRebuildStrategy`, `hasSqliteTypeChange`,
//! `canAddColumn`), `:1669` (the name from the input), `:1734` (the preview route), `:1758` (rebuild
//! statements keep their quotes), `:1786-1788` (`canApply`), `:2669-2670` (local order, drag controls),
//! `:3635` (history target), `:3739` (rebuild apply), `:3759-3763` (create-mode save), `:3913` (create
//! mode only marks the draft hydrated), `:5200-5203` (`sqliteRebuildNotice`);
//! `TableStructureEditor.primaryKey.spec.ts:599`.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

use dbx_core::history::HistoryEntry;
use dbx_core::models::connection::ConnectionConfig;
use dbx_core::schema::TablePartitionStatus;
use dbx_core::table_structure_sql::{SqliteTableStructurePreview, TableStructureSqlOptions};
use dbx_core::types::{ColumnInfo, ConstraintInfo, ForeignKeyInfo, IndexInfo, QueryResult, TableInfo, TriggerInfo};
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::grid::layout_store::cached_table_column_order;
use dbx_gpui::i18n::{t, I18n, Locale};
use dbx_gpui::query::guarded::Guarded;
use dbx_gpui::query::guards::{Clock, SystemClock};
use dbx_gpui::services;
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::settings::SettingsStore;
use dbx_gpui::structure::apply::{ApplyExec, StructureApplyPorts};
use dbx_gpui::structure::draft::ColumnDraft;
use dbx_gpui::structure::metadata::{StructureMetadataBackend, StructureTarget};
use dbx_gpui::structure::persist::StructureEditorDraft;
use dbx_gpui::structure::preview::{DdlEdit, StructurePreviewBackend, StructureWarning};
use dbx_gpui::structure_editor::column_rules::{can_show_column_drag_controls, uses_local_column_order};
use dbx_gpui::structure_editor::create::{create_history_target, shows_sqlite_rebuild_notice};
use dbx_gpui::structure_editor::ddl_hook::{DdlTabHook, StructureDdlTab};
use dbx_gpui::structure_editor::state::{EditorContext, PreviewState};
use dbx_gpui::structure_editor::tab::InitialTabRequest;
use dbx_gpui::structure_editor::{StructureEditor, StructureEditorEvent};
use dbx_gpui::workspace::title_bar::Toast;
use futures::future::LocalBoxFuture;
use gpui_kit::component::input::InputState;
use gpui_kit::{
    px, size, AnyElement, App, AppContext as _, Context, Entity, IntoElement as _, Modifiers, TestAppContext,
    VisualTestContext, Window,
};
use serde_json::{json, Value};

// ---------------------------------------------------------------------------------------------
// Fakes
// ---------------------------------------------------------------------------------------------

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

/// A new column draft (`new:` id, no original), as Add Column makes.
fn new_column(name: &str, data_type: &str) -> ColumnDraft {
    serde_json::from_value(json!({
        "id": format!("new:{name}"), "name": name, "dataType": data_type, "isNullable": true, "isPrimaryKey": false,
    }))
    .expect("column draft")
}

/// What the fake backend answers and records.
#[derive(Default)]
struct FakeState {
    /// The edited table's columns.
    base: RefCell<Vec<ColumnInfo>>,
    /// Every backend method called, in order.
    calls: RefCell<Vec<&'static str>>,
    /// The SQL of every `query` call.
    queries: RefCell<Vec<String>>,
}

impl FakeState {
    fn record(&self, method: &'static str) {
        self.calls.borrow_mut().push(method);
    }

    fn called(&self, method: &str) -> usize {
        self.calls.borrow().iter().filter(|call| **call == method).count()
    }
}

struct Fake(Rc<FakeState>);

impl StructureMetadataBackend for Fake {
    fn ensure_connected(&self, _: &str) -> LocalBoxFuture<'static, Result<(), String>> {
        self.0.record("ensure_connected");
        ok(())
    }
    fn columns(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ColumnInfo>, String>> {
        self.0.record("columns");
        ok(self.0.base.borrow().clone())
    }
    fn indexes(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<IndexInfo>, String>> {
        self.0.record("indexes");
        ok(Vec::new())
    }
    fn foreign_keys(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ForeignKeyInfo>, String>> {
        self.0.record("foreign_keys");
        ok(Vec::new())
    }
    fn constraints(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ConstraintInfo>, String>> {
        self.0.record("constraints");
        ok(Vec::new())
    }
    fn triggers(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TriggerInfo>, String>> {
        self.0.record("triggers");
        ok(Vec::new())
    }
    fn table_comment(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        self.0.record("table_comment");
        ok(Some(String::new()))
    }
    fn list_tables(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TableInfo>, String>> {
        self.0.record("list_tables");
        ok(Vec::new())
    }
    fn table_owner(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        self.0.record("table_owner");
        ok(None)
    }
    fn partition_status(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<TablePartitionStatus, String>> {
        self.0.record("partition_status");
        Box::pin(async { Err("no probe".to_string()) })
    }
    fn mysql_auto_increment(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        self.0.record("mysql_auto_increment");
        ok(None)
    }
    fn data_types(&self, _: &str, _: &str) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        self.0.record("data_types");
        ok(Vec::new())
    }
    fn query(
        &self,
        _: &str,
        _: &str,
        sql: String,
        _: Option<usize>,
    ) -> LocalBoxFuture<'static, Result<QueryResult, String>> {
        self.0.record("query");
        self.0.queries.borrow_mut().push(sql);
        Box::pin(async { Err("no query".to_string()) })
    }
}

/// The SQLite rebuild preview (`api.previewSqliteTableStructureChange`): answers from a queue and
/// records the options it was sent.
#[derive(Default)]
struct FakePreview {
    calls: Cell<usize>,
    options: RefCell<Vec<TableStructureSqlOptions>>,
    answers: RefCell<VecDeque<Result<SqliteTableStructurePreview, String>>>,
}

impl FakePreview {
    fn answer(&self, statements: &[&str], revision: &str) {
        self.answers.borrow_mut().push_back(Ok(SqliteTableStructurePreview {
            statements: statements.iter().map(|statement| statement.to_string()).collect(),
            warnings: Vec::new(),
            schema_revision: revision.to_string(),
        }));
    }
}

struct SharedPreview(Rc<FakePreview>);

impl StructurePreviewBackend for SharedPreview {
    fn preview_sqlite(
        &self,
        _: &StructureTarget,
        options: TableStructureSqlOptions,
    ) -> LocalBoxFuture<'static, Result<SqliteTableStructurePreview, String>> {
        self.0.calls.set(self.0.calls.get() + 1);
        self.0.options.borrow_mut().push(options);
        let answer = self.0.answers.borrow_mut().pop_front().unwrap_or_else(|| Err("no answer queued".to_string()));
        Box::pin(async move { answer })
    }
}

/// What the fake apply ports ran.
#[derive(Default)]
struct PortsState {
    /// `executeBatch` statements, one entry per apply.
    executed: RefCell<Vec<Vec<String>>>,
    /// `applySqliteTableStructureChange`: (table name of the options, revision).
    sqlite: RefCell<Vec<(String, String)>>,
    history: RefCell<Vec<HistoryEntry>>,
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
        _: &StructureTarget,
        options: TableStructureSqlOptions,
        revision: String,
    ) -> LocalBoxFuture<'static, Result<Option<i64>, String>> {
        self.0.sqlite.borrow_mut().push((options.table_name, revision));
        ok(Some(0))
    }
    fn record_history(&mut self, entry: HistoryEntry) -> LocalBoxFuture<'static, ()> {
        self.0.history.borrow_mut().push(entry);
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

thread_local! {
    /// How many DDL tabs the installed factory built.
    static DDL_TABS_BUILT: Cell<usize> = const { Cell::new(0) };
}

struct FakeDdlTab(DdlEdit);

impl StructureDdlTab for FakeDdlTab {
    fn ddl_edit(&self) -> &DdlEdit {
        &self.0
    }
    fn render(&mut self, _: &mut Window, _: &mut Context<StructureEditor>) -> AnyElement {
        gpui_kit::div().into_any_element()
    }
    fn on_activated(&mut self, _: &mut Window, _: &mut Context<StructureEditor>) {}
    fn on_deactivated(&mut self, _: &mut Context<StructureEditor>) {}
    fn fetch(&mut self, _: bool, _: &mut Window, _: &mut Context<StructureEditor>) -> gpui_kit::Task<()> {
        gpui_kit::Task::ready(())
    }
    fn is_loading(&self) -> bool {
        false
    }
    fn sync_draft(&mut self, _: &App) -> bool {
        false
    }
    fn on_saved(&mut self, _: &mut Context<StructureEditor>) {}
    fn reset_draft(&mut self, _: &mut Context<StructureEditor>) {}
    fn focus_search(&mut self, _: &mut Window, _: &mut Context<StructureEditor>) -> bool {
        false
    }
}

fn fake_ddl_tab(
    _: &EditorContext,
    _: Option<&StructureEditorDraft>,
    _: &mut Window,
    _: &mut Context<StructureEditor>,
) -> Box<dyn StructureDdlTab> {
    DDL_TABS_BUILT.with(|built| built.set(built.get() + 1));
    Box::new(FakeDdlTab(DdlEdit { content: String::new(), draft: None }))
}

// ---------------------------------------------------------------------------------------------
// Harness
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

#[derive(Default)]
struct Options {
    /// `generateSqlQuoteIdentifiers` off (`primaryKey.spec.ts:599`).
    unquoted: bool,
    /// A DDL tab factory is installed (R2) and the context says the DDL tab is available.
    ddl_hook: bool,
    /// A settings store over this temp dir (the local column order lives there).
    settings_dir: Option<std::path::PathBuf>,
}

struct Shell {
    editor: Entity<StructureEditor>,
    cx: VisualTestContext,
    fake: Rc<FakeState>,
    preview: Rc<FakePreview>,
    ports: Rc<PortsState>,
    events: Rc<RefCell<Vec<String>>>,
}

fn config(db_type: &str) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "c1", "name": "Main", "db_type": db_type, "host": "localhost", "port": 1,
        "username": "", "password": "",
    }))
    .expect("config")
}

/// An editor of `table` (`""` = create mode) on a `db_type` connection, in a 1280x800 window.
/// SQLite-family connections use database and schema `main`, the others `app` / `public`.
fn open_shell(
    cx: &mut TestAppContext,
    db_type: &str,
    table: &str,
    columns: Vec<ColumnInfo>,
    options: Options,
) -> Shell {
    let fake = Rc::new(FakeState::default());
    *fake.base.borrow_mut() = columns;
    let preview = Rc::new(FakePreview::default());
    let ports = Rc::new(PortsState::default());
    let config = config(db_type);
    let target = if matches!(db_type, "sqlite" | "rqlite") {
        StructureTarget::from_config(&config, "main", None, Some("main"), table)
    } else {
        StructureTarget::from_config(&config, "app", None, Some("public"), table)
    };
    let ctx = EditorContext::new(target, config, options.ddl_hook);
    if options.settings_dir.is_some() {
        cx.executor().allow_parking();
    }
    cx.update(|cx| {
        if !cx.has_global::<I18n>() {
            gpui_kit::component::init(cx);
            cx.set_global(I18n::new(Locale::En));
        }
        let mut settings = EditorSettingsView::defaults();
        if options.unquoted {
            settings.set_raw("generateSqlQuoteIdentifiers", json!(false));
        }
        cx.set_global(settings);
        if options.ddl_hook {
            cx.set_global(DdlTabHook(Some(fake_ddl_tab)));
        }
        if let Some(dir) = &options.settings_dir {
            let services = services::open(AppPaths::at(dir.join("data"))).expect("services");
            let store = SettingsStore::open(services.storage.clone(), services::runtime().unwrap()).expect("settings");
            cx.set_global(services);
            cx.set_global(store);
        }
    });
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let backend: Rc<dyn StructureMetadataBackend> = Rc::new(Fake(fake.clone()));
    let (ports_state, preview_backend) = (ports.clone(), preview.clone());
    let window = cx.add_window(move |window, cx| {
        let editor = cx.new(|cx| {
            let mut editor = StructureEditor::new_for_test(
                "s1".into(),
                ctx,
                InitialTabRequest::default(),
                None,
                backend,
                Rc::new(move || Box::new(FakePorts(ports_state.clone())) as Box<dyn StructureApplyPorts>),
                window,
                cx,
            );
            editor.set_preview_backend(Rc::new(SharedPreview(preview_backend)));
            editor
        });
        *out.borrow_mut() = Some(editor.clone());
        gpui_kit::component::Root::new(editor, window, cx)
    });
    let editor = slot.borrow_mut().take().expect("editor");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1280.), px(800.)));
    let events: Rc<RefCell<Vec<String>>> = Rc::default();
    let sink = events.clone();
    cx.update(|_, cx| {
        cx.subscribe(&editor, move |_, event: &StructureEditorEvent, _| {
            sink.borrow_mut().push(match event {
                StructureEditorEvent::DraftChanged(Value::Null) => "draft:null".to_string(),
                StructureEditorEvent::DraftChanged(_) => "draft".to_string(),
                StructureEditorEvent::Saved { comment_changed } => format!("saved:{comment_changed}"),
                StructureEditorEvent::Close => "close".to_string(),
                StructureEditorEvent::OpenSettings { .. } => "open-settings".to_string(),
            });
        })
        .detach();
    });
    Shell { editor, cx, fake, preview, ports, events }
}

/// Native SQLite `main.users (id INTEGER PRIMARY KEY, age TEXT)`, quoting off.
fn sqlite_users(cx: &mut TestAppContext, db_type: &str) -> Shell {
    let columns = vec![column("id", "INTEGER", true), column("age", "TEXT", false)];
    let mut shell = open_shell(cx, db_type, "users", columns, Options { unquoted: true, ..Options::default() });
    shell.start_loaded();
    shell
}

impl Shell {
    fn start(&mut self) {
        let editor = self.editor.clone();
        self.cx.update(|window, cx| editor.update(cx, |editor, cx| editor.ensure_started(window, cx)));
        self.cx.run_until_parked();
    }

    fn start_loaded(&mut self) {
        self.start();
        self.wait(|editor| !editor.state().loading && !editor.state().secondary.any());
    }

    fn wait(&mut self, mut done: impl FnMut(&StructureEditor) -> bool) {
        let editor = self.editor.clone();
        wait_until(&mut self.cx, |cx| cx.update(|_, cx| done(editor.read(cx))));
    }

    fn read<R>(&mut self, f: impl FnOnce(&StructureEditor, &App) -> R) -> R {
        let editor = self.editor.clone();
        self.cx.update(|_, cx| f(editor.read(cx), cx))
    }

    fn update(&mut self, f: impl FnOnce(&mut StructureEditor, &mut Window, &mut Context<StructureEditor>)) {
        let editor = self.editor.clone();
        self.cx.update(|window, cx| editor.update(cx, |editor, cx| f(editor, window, cx)));
        self.cx.run_until_parked();
    }

    /// A draft change the way the grid makes one (draft, then the preview schedule).
    fn edit(&mut self, f: impl FnOnce(&mut dbx_gpui::structure::draft::StructureDraftState)) {
        self.update(|editor, window, cx| editor.update_draft(f, window, cx));
    }

    /// The 300 ms debounce, then the settled preview.
    fn settle(&mut self) {
        self.cx.executor().advance_clock(Duration::from_millis(300));
        self.cx.run_until_parked();
        self.wait(|editor| !editor.state().preview.pending && !editor.state().preview.loading);
    }

    fn has(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.cx.run_until_parked();
    }

    /// Clicks Apply and waits until the apply ran.
    fn apply(&mut self) {
        self.click("structure-apply");
        self.wait(|editor| !editor.state().saving && !editor.state().post_save_refreshing);
        self.cx.run_until_parked();
    }

    fn statements(&mut self) -> Vec<String> {
        self.read(|editor, _| editor.state().preview.statements.clone())
    }

    fn can_apply(&mut self) -> bool {
        self.read(|editor, _| editor.can_apply())
    }

    fn names(&mut self) -> Vec<String> {
        self.read(|editor, _| editor.state().draft.columns.iter().map(|column| column.name.clone()).collect())
    }

    /// Types as a user does: focus, select all, type over it. (A silent `set_value("")` would leave
    /// the draft as it was, and the editor's draft-to-input sync would put the old text back.)
    fn type_into(&mut self, input: Entity<InputState>, text: &str) {
        // Focus first and let the frame draw, so the input shows the draft before it is selected.
        self.cx.update(|window, cx| input.update(cx, |input, cx| input.focus(window, cx)));
        self.cx.run_until_parked();
        self.cx.update(|window, cx| input.update(cx, |input, cx| input.select_all(window, cx)));
        self.cx.simulate_input(text);
        self.cx.run_until_parked();
    }

    fn type_table_name(&mut self, name: &str) {
        let input = self.read(|editor, _| editor.name_input().clone());
        self.type_into(input, name);
    }
}

// ---------------------------------------------------------------------------------------------
// Create mode
// ---------------------------------------------------------------------------------------------

/// `TSE:3913`: the create branch of `onMounted` only marks the draft hydrated. There is no structure
/// load, no owner or roles load, no counter and no DDL tab (`TSE:4291`); Refresh is hidden
/// (`TSE:4202`). The only calls are the mount's `loadDynamicDataTypeOptions` (`TSE:3895`).
#[gpui_kit::test]
fn create_mode_loads_nothing(cx: &mut TestAppContext) {
    DDL_TABS_BUILT.with(|built| built.set(0));
    let mut shell = open_shell(cx, "postgres", "", Vec::new(), Options { ddl_hook: true, ..Options::default() });
    shell.start();
    shell.cx.executor().advance_clock(Duration::from_millis(1_000));
    shell.cx.run_until_parked();

    let calls = shell.fake.calls.borrow().clone();
    assert!(
        calls.iter().all(|call| matches!(*call, "ensure_connected" | "data_types")),
        "create mode loads no metadata: {calls:?}"
    );
    for method in ["columns", "table_comment", "indexes", "foreign_keys", "constraints", "triggers", "table_owner"] {
        assert_eq!(shell.fake.called(method), 0, "{method}");
    }
    assert_eq!(shell.fake.called("partition_status"), 0, "no partition probe");
    assert_eq!(shell.fake.called("mysql_auto_increment"), 0, "no counter");
    assert_eq!(shell.fake.called("query"), 0, "no owner roles, no engine on postgres");
    assert_eq!(DDL_TABS_BUILT.with(Cell::get), 0, "no DDL tab in create mode");

    let (loaded, loading, hydrated_columns) = shell.read(|editor, _| {
        let state = editor.state();
        (state.loaded.len(), state.loading, state.draft.columns.len())
    });
    assert_eq!(loaded, 0, "no facet is loaded");
    assert!(!loading);
    assert_eq!(hydrated_columns, 0, "create mode starts with no column (`TSE:1811`)");
    assert!(shell.events.borrow().iter().any(|event| event == "draft"), "the draft is marked hydrated and synced");

    assert!(shell.has("structure-new-table-name"));
    assert!(!shell.has("structure-refresh"));
    assert!(!shell.has("structure-owner-row"), "no owner row in create mode (`TSE:1142`)");
    assert!(shell.has("structure-tab-columns"));
    assert!(!shell.has("structure-tab-ddl"), "no DDL trigger in create mode");

    // MySQL loads the engines in create mode, but never the table's own engine row (`TSE:1998`).
    let mut mysql = open_shell(cx, "mysql", "", Vec::new(), Options::default());
    mysql.start();
    mysql.cx.run_until_parked();
    let queries = mysql.fake.queries.borrow().clone();
    assert!(queries.iter().any(|sql| sql == "SHOW ENGINES"), "{queries:?}");
    assert!(queries.iter().all(|sql| !sql.contains("SELECT ENGINE AS engine")), "{queries:?}");
    assert_eq!(mysql.fake.called("columns"), 0);
    assert_eq!(mysql.fake.called("mysql_auto_increment"), 0);
}

/// `TSE:1669`, `:1788`: the table name comes from the name input, trimmed; without it there is no
/// `CREATE TABLE` and Apply stays disabled.
#[gpui_kit::test]
fn create_mode_apply_needs_a_name(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "postgres", "", Vec::new(), Options::default());
    shell.start();
    shell.edit(|draft| draft.columns.push(new_column("id", "integer")));
    shell.settle();
    assert!(shell.statements().is_empty(), "no statement without a name");
    let warnings = shell.read(|editor, _| editor.state().preview.warnings.clone());
    assert!(!warnings.is_empty(), "the builder asks for the name: {warnings:?}");
    assert!(!shell.can_apply());
    shell.click("structure-apply");
    assert!(shell.ports.executed.borrow().is_empty(), "a disabled Apply runs nothing");

    // `canApply`'s own name gate (`isCreateMode ? !!newTableName.trim()`), whatever the preview says.
    shell.update(|editor, _, _| {
        let state = editor.state_mut();
        state.draft.new_table_name = "   ".into();
        state.preview =
            PreviewState { statements: vec!["CREATE TABLE x (id integer)".into()], ..PreviewState::default() };
    });
    assert!(!shell.can_apply(), "a blank name never applies");

    shell.type_table_name("  orders ");
    assert_eq!(shell.read(|editor, _| editor.state().draft.new_table_name.clone()), "  orders ");
    shell.settle();
    let statements = shell.statements();
    assert_eq!(statements.len(), 1, "{statements:?}");
    assert!(statements[0].starts_with("CREATE TABLE"), "the create route (`TSE:1734`): {statements:?}");
    assert!(statements[0].contains("orders") && !statements[0].contains("  orders"), "{statements:?}");
    assert!(shell.can_apply());

    shell.apply();
    assert_eq!(*shell.ports.executed.borrow(), vec![statements]);
    let history = shell.ports.history.borrow();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].target, create_history_target("  orders "));
    assert_eq!(history[0].target, "orders");
}

/// `TSE:3759-3763`: a create-mode save clears the draft, then emits `saved` (with the comment flag) and
/// `close`; it reloads nothing (the workspace refreshes the tree only, `NT:370-375`).
#[gpui_kit::test]
fn create_mode_save_clears_draft_emits_saved_then_close(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "postgres", "", Vec::new(), Options::default());
    shell.start();
    shell.type_table_name("orders");
    shell.edit(|draft| {
        draft.columns.push(new_column("id", "integer"));
        draft.table_comment = "Orders".into();
    });
    shell.settle();
    assert!(shell.can_apply());
    let before = shell.events.borrow().len();
    let calls_before = shell.fake.calls.borrow().len();

    shell.apply();

    let after: Vec<String> = shell.events.borrow()[before..].to_vec();
    assert_eq!(after, ["draft:null", "saved:true", "close"], "clearDraft, saved, close, in Vue's order");
    let saved = shell.cx.update(|_, cx| t(cx, "structureEditor.saved").to_string());
    assert_eq!(shell.cx.update(|_, cx| Toast::message(cx).map(|m| m.to_string())), Some(saved));
    assert_eq!(shell.ports.executed.borrow().len(), 1);
    let calls: Vec<&str> = shell.fake.calls.borrow()[calls_before..].to_vec();
    assert!(!calls.contains(&"columns"), "create mode does not reload after a save: {calls:?}");
    assert!(shell.statements().is_empty(), "the applied preview is cleared");
}

/// `usesLocalTableColumnOrder` (`TSE:2669`) is never on in create mode: a move changes the draft only,
/// with no stored order and no notice. The same move in edit mode would store the order.
#[gpui_kit::test]
fn create_mode_has_no_local_column_order(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut shell = open_shell(
        cx,
        "postgres",
        "",
        Vec::new(),
        Options { settings_dir: Some(dir.path().to_path_buf()), ..Options::default() },
    );
    shell.start();
    assert!(!shell.read(|editor, _| uses_local_column_order(editor.context())));
    shell.edit(|draft| {
        draft.columns.push(new_column("id", "integer"));
        draft.columns.push(new_column("name", "text"));
    });
    shell.update(|editor, window, cx| editor.move_column_to(0, 2, window, cx));
    assert_eq!(shell.names(), ["name", "id"], "the move changes the draft");
    assert!(!shell.read(|editor, _| editor.local_column_order_notice_shown()), "no local-order notice");
    assert_eq!(shell.cx.update(|_, cx| Toast::message(cx)), None);
    let stored = shell.read(|editor, cx| cached_table_column_order(&editor.local_column_order_scope_key(), cx));
    assert!(stored.is_none_or(|order| order.is_empty()), "nothing is stored for a table that does not exist");

    // The same dialect in edit mode keeps a local order.
    let edit = EditorContext::new(
        StructureTarget::from_config(&config("postgres"), "app", None, Some("public"), "users"),
        config("postgres"),
        false,
    );
    assert!(uses_local_column_order(&edit));
}

/// `canShowColumnDragControls` (`TSE:2670`): create mode always shows the drag grips, even for a type
/// whose existing tables cannot be reordered at all.
#[gpui_kit::test]
fn drag_controls_shown_in_create_mode(cx: &mut TestAppContext) {
    let context = |db_type: &str, table: &str| {
        let config = config(db_type);
        EditorContext::new(StructureTarget::from_config(&config, "app", None, None, table), config, false)
    };
    assert!(can_show_column_drag_controls(&context("redis", "")), "create mode");
    assert!(!can_show_column_drag_controls(&context("redis", "k")), "no reorder, no local order");
    assert!(can_show_column_drag_controls(&context("sqlserver", "")));

    let mut shell = open_shell(cx, "postgres", "", Vec::new(), Options::default());
    shell.start();
    shell.edit(|draft| {
        draft.columns.push(new_column("id", "integer"));
        draft.columns.push(new_column("name", "text"));
    });
    shell.wait(|editor| editor.columns_grid().is_some());
    shell.cx.run_until_parked();
    assert!(shell.has("form-grid-grip-0") && shell.has("form-grid-grip-1"), "a grip per row");
}

// ---------------------------------------------------------------------------------------------
// SQLite
// ---------------------------------------------------------------------------------------------

/// `TSE:1120-1121`, `:1734`, `:1758`, `:1786`, `:3739`, `:5200`: a type change on native SQLite shows the
/// rebuild notice, previews through one rebuild-plan call whose statements keep their quotes
/// (`primaryKey.spec.ts:599`), and Apply sends that plan's revision. A blank revision keeps Apply
/// disabled. An rqlite connection has no rebuild strategy: the alter route, no notice.
#[gpui_kit::test]
fn sqlite_type_change_shows_notice_and_uses_revision(cx: &mut TestAppContext) {
    let mut shell = sqlite_users(cx, "sqlite");
    let quoted = [
        "CREATE TABLE \"main\".\"__dbx_users_new\" (\"id\" INTEGER PRIMARY KEY, \"age\" INTEGER);",
        "INSERT INTO \"main\".\"__dbx_users_new\" (\"id\", \"age\") SELECT \"id\", \"age\" FROM \"main\".\"users\";",
    ];
    shell.preview.answer(&quoted, "rev-1");
    assert!(!shell.read(|editor, _| editor.shows_sqlite_rebuild_notice()), "nothing changed yet");

    shell.edit(|draft| draft.columns[1].data_type = "INTEGER".into());
    assert!(shell.read(|editor, _| editor.shows_sqlite_rebuild_notice()), "the notice follows the draft at once");
    assert!(shell.read(|editor, _| shows_sqlite_rebuild_notice(editor.state(), editor.context(), false)));
    assert!(!shell.can_apply(), "pending");
    shell.settle();

    assert_eq!(shell.preview.calls.get(), 1, "one rebuild-plan preview");
    assert_eq!(shell.preview.options.borrow()[0].table_name, "users");
    assert_eq!(shell.statements(), quoted.map(String::from), "byte for byte, quotes kept with the setting off");
    assert_eq!(shell.read(|editor, _| editor.state().preview.sqlite_revision.clone()), Some("rev-1".to_string()));
    assert!(shell.has("structure-preview-sqlite-notice"));
    assert!(shell.can_apply());

    shell.apply();
    assert_eq!(*shell.ports.sqlite.borrow(), vec![("users".to_string(), "rev-1".to_string())], "the revision is sent");
    assert!(shell.ports.executed.borrow().is_empty(), "the plan is not run as a batch");
    assert_eq!(shell.ports.history.borrow()[0].operation, "ALTER TABLE", "`TSE:3634`");

    // A plan without a revision cannot apply (`!hasSqliteTypeChange || !!sqliteSchemaRevision`).
    shell.preview.answer(&quoted, "");
    shell.edit(|draft| draft.columns[1].data_type = "REAL".into());
    shell.settle();
    assert!(!shell.statements().is_empty());
    assert_eq!(shell.read(|editor, _| editor.state().preview.sqlite_revision.clone()), Some(String::new()));
    assert!(!shell.can_apply(), "a blank revision keeps Apply disabled");
    shell.click("structure-apply");
    assert_eq!(shell.ports.sqlite.borrow().len(), 1, "nothing more ran");

    // rqlite: the alter route (`nativeSqliteCapabilities` is native SQLite only).
    let mut rqlite = sqlite_users(cx, "rqlite");
    rqlite.edit(|draft| draft.columns[1].data_type = "INTEGER".into());
    assert!(!rqlite.read(|editor, _| editor.shows_sqlite_rebuild_notice()));
    rqlite.settle();
    assert_eq!(rqlite.preview.calls.get(), 0, "no rebuild-plan preview on rqlite");
    assert_eq!(rqlite.read(|editor, _| editor.state().preview.sqlite_revision.clone()), None);
    assert!(!rqlite.has("structure-preview-sqlite-notice"));
}

/// A rename alone is not a type change: native SQLite previews and applies it through the alter route
/// (`ALTER TABLE .. RENAME COLUMN`), with no notice and no revision.
#[gpui_kit::test]
fn sqlite_rename_only_uses_alter_route(cx: &mut TestAppContext) {
    let mut shell = sqlite_users(cx, "sqlite");
    shell.edit(|draft| draft.columns[1].name = "years".into());
    assert!(!shell.read(|editor, _| editor.shows_sqlite_rebuild_notice()));
    shell.settle();

    assert_eq!(shell.preview.calls.get(), 0, "no rebuild-plan preview");
    let statements = shell.statements();
    assert!(statements.iter().any(|statement| statement.contains("RENAME COLUMN")), "{statements:?}");
    assert_eq!(shell.read(|editor, _| editor.state().preview.sqlite_revision.clone()), None);
    let warnings: Vec<StructureWarning> = shell.read(|editor, _| editor.state().preview.warnings.clone());
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(!shell.has("structure-preview-sqlite-notice"));
    assert!(shell.can_apply());

    shell.apply();
    assert_eq!(*shell.ports.executed.borrow(), vec![statements], "the alter statements run as a batch");
    assert!(shell.ports.sqlite.borrow().is_empty(), "no rebuild apply");
}
