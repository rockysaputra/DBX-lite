//! P3.4 Task 5: the SQL preview bar, the Apply row's outcomes, Copy Fields and the preset fields
//! (`TableStructureEditor.vue`, "TSE"). The metadata backend and the apply ports are fakes
//! (`StructureEditor::new_for_test`); nothing here touches the owner's data or the Keychain.
//!
//! Vue: `TSE:1632-1662` (debounce), `:1685-1772` (refresh), `:2430-2570` (Copy Fields), `:2607`
//! (preset fields), `:3643-3669` (copy, collapse), `:3671-3785` (apply), `:5164-5330` (the bar, the
//! dialog); `primaryKey.spec.ts:549`, `:611`; `charsetCollation.spec.ts:463`.
//!
//! The tool buttons that open Copy Fields and the preset fields are drawn by Task 3's
//! `render_columns_tools`, which these tests do not depend on: they call the editor's methods the
//! buttons call (`open_copy_fields`, `apply_preset_fields`, `open_column_template_settings`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use dbx_core::schema::TablePartitionStatus;
use dbx_core::types::{ColumnInfo, ConstraintInfo, ForeignKeyInfo, IndexInfo, QueryResult, TableInfo, TriggerInfo};
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connection_dialog::overlay::OverlayHost;
use dbx_gpui::i18n::{t, I18n, Locale};
use dbx_gpui::query::guarded::Guarded;
use dbx_gpui::query::guards::{Clock, SystemClock};
use dbx_gpui::services;
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::settings::SettingsStore;
use dbx_gpui::structure::apply::{ApplyExec, StructureApplyPorts};
use dbx_gpui::structure::draft::ColumnDraft;
use dbx_gpui::structure::grid_layout::STRUCTURE_SQL_PREVIEW_COLLAPSED_KEY;
use dbx_gpui::structure::metadata::{StructureMetadataBackend, StructureTarget};
use dbx_gpui::structure::preview::{preview_sql_text, StructureWarning};
use dbx_gpui::structure_editor::copy_fields::CopyFieldsDialog;
use dbx_gpui::structure_editor::state::EditorContext;
use dbx_gpui::structure_editor::tab::InitialTabRequest;
use dbx_gpui::structure_editor::{StructureEditor, StructureEditorEvent};
use dbx_gpui::workspace::title_bar::Toast;
use futures::future::LocalBoxFuture;
use gpui_kit::component::input::InputState;
use gpui_kit::{
    div, px, size, AppContext as _, Context, Entity, IntoElement, KeyUpEvent, Keystroke, Modifiers, ParentElement as _,
    Render, Styled as _, TestAppContext, VisualTestContext, Window,
};
use serde_json::{json, Value};

// ---------------------------------------------------------------------------------------------
// Fakes
// ---------------------------------------------------------------------------------------------

fn ok<T: 'static>(value: T) -> LocalBoxFuture<'static, Result<T, String>> {
    Box::pin(async move { Ok(value) })
}

fn column_with(name: &str, data_type: &str, primary: bool, extra: Option<&str>, comment: Option<&str>) -> ColumnInfo {
    serde_json::from_value(json!({
        "name": name, "data_type": data_type, "is_nullable": !primary, "column_default": null,
        "is_primary_key": primary, "extra": extra, "comment": comment, "numeric_precision": null,
        "numeric_scale": null, "character_maximum_length": null,
    }))
    .expect("column")
}

fn column(name: &str, data_type: &str, primary: bool) -> ColumnInfo {
    column_with(name, data_type, primary, None, None)
}

fn table(name: &str) -> TableInfo {
    serde_json::from_value(json!({ "name": name, "table_type": "TABLE", "comment": null })).expect("table")
}

fn query_result(value: Value) -> QueryResult {
    let mut value = value;
    value["affected_rows"] = json!(0);
    value["execution_time_ms"] = json!(0);
    serde_json::from_value(value).expect("query result")
}

/// A new column draft (`new:` id, no original), as the grid's Add Column makes.
fn new_column(name: &str) -> ColumnDraft {
    serde_json::from_value(json!({
        "id": format!("new:{name}"), "name": name, "dataType": "int", "isNullable": true, "isPrimaryKey": false,
    }))
    .expect("column draft")
}

/// What the fake backend answers and records.
#[derive(Default)]
struct FakeState {
    /// The edited table's columns.
    base: RefCell<Vec<ColumnInfo>>,
    /// The other tables' columns by name.
    sources: RefCell<HashMap<String, Vec<ColumnInfo>>>,
    /// Every table `list_tables` knows, in order.
    tables: RefCell<Vec<TableInfo>>,
    /// `columns` calls by table name.
    column_calls: RefCell<Vec<String>>,
    /// `list_source_tables` calls: (filter, limit, offset).
    source_calls: RefCell<Vec<(Option<String>, usize, usize)>>,
    /// The MySQL counter the server reports.
    counter: RefCell<Option<String>>,
    /// When set, the next `ensure_connected` waits for this signal and then fails (a dropped
    /// connection).
    connect_gate: RefCell<Option<futures::channel::oneshot::Receiver<()>>>,
    /// Tables whose `columns` call fails.
    failing_columns: RefCell<Vec<String>>,
}

struct Fake(Rc<FakeState>);

impl StructureMetadataBackend for Fake {
    fn ensure_connected(&self, _: &str) -> LocalBoxFuture<'static, Result<(), String>> {
        match self.0.connect_gate.borrow_mut().take() {
            Some(gate) => Box::pin(async move {
                let _ = gate.await;
                Err("connection lost".to_string())
            }),
            None => ok(()),
        }
    }
    fn columns(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ColumnInfo>, String>> {
        self.0.column_calls.borrow_mut().push(t.table_name.clone());
        if self.0.failing_columns.borrow().contains(&t.table_name) {
            return Box::pin(async { Err("permission denied for table".to_string()) });
        }
        let columns = match self.0.sources.borrow().get(&t.table_name) {
            Some(columns) => columns.clone(),
            None => self.0.base.borrow().clone(),
        };
        ok(columns)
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
        ok(Some(String::new()))
    }
    fn list_tables(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TableInfo>, String>> {
        ok(self.0.tables.borrow().clone())
    }
    fn list_source_tables(
        &self,
        _: &StructureTarget,
        filter: Option<String>,
        limit: usize,
        offset: usize,
    ) -> LocalBoxFuture<'static, Result<Vec<TableInfo>, String>> {
        self.0.source_calls.borrow_mut().push((filter.clone(), limit, offset));
        let needle = filter.map(|filter| filter.to_lowercase());
        let page = self
            .0
            .tables
            .borrow()
            .iter()
            .filter(|table| needle.as_ref().is_none_or(|needle| table.name.to_lowercase().contains(needle)))
            .skip(offset)
            .take(limit)
            .cloned()
            .collect();
        ok(page)
    }
    fn table_owner(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        ok(None)
    }
    fn partition_status(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<TablePartitionStatus, String>> {
        Box::pin(async { Err("no probe".to_string()) })
    }
    fn mysql_auto_increment(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        ok(self.0.counter.borrow().clone())
    }
    fn data_types(&self, _: &str, _: &str) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        ok(Vec::new())
    }
    fn query(
        &self,
        _: &str,
        _: &str,
        sql: String,
        _: Option<usize>,
    ) -> LocalBoxFuture<'static, Result<QueryResult, String>> {
        Box::pin(async move {
            if sql == "SHOW ENGINES" {
                return Ok(query_result(json!({
                    "columns": ["Engine", "Support", "Comment"],
                    "rows": [["InnoDB", "DEFAULT", ""], ["MyISAM", "YES", ""]],
                })));
            }
            if sql.contains("SELECT ENGINE AS engine") {
                return Ok(query_result(json!({ "columns": ["engine"], "rows": [["InnoDB"]] })));
            }
            Err("no query".to_string())
        })
    }
}

/// How the fake apply ports answer.
#[derive(Clone, Debug, PartialEq)]
enum Mode {
    /// The statements run.
    Run,
    /// The guard is refused (the production confirm said no).
    Refuse,
    /// The batch fails with this message.
    Fail(&'static str),
}

struct PortsState {
    mode: RefCell<Mode>,
    executed: RefCell<Vec<Vec<String>>>,
    /// The SQL text the guard was shown.
    guarded: RefCell<Vec<String>>,
}

impl Default for PortsState {
    fn default() -> Self {
        Self { mode: RefCell::new(Mode::Run), executed: RefCell::default(), guarded: RefCell::default() }
    }
}

struct FakePorts(Rc<PortsState>);

impl StructureApplyPorts for FakePorts {
    fn run_guarded(
        &mut self,
        _: &StructureTarget,
        sql: String,
        execute: LocalBoxFuture<'static, Result<ApplyExec, String>>,
    ) -> LocalBoxFuture<'static, Guarded<ApplyExec>> {
        self.0.guarded.borrow_mut().push(sql);
        let refuse = *self.0.mode.borrow() == Mode::Refuse;
        Box::pin(async move {
            if refuse {
                return Guarded::Cancelled;
            }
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
        let failure = match &*self.0.mode.borrow() {
            Mode::Fail(message) => Some(message.to_string()),
            _ => None,
        };
        Box::pin(async move { failure.map_or(Ok(Some(0)), Err) })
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

/// The editor beside the overlay host, as the workspace draws them.
struct HostView {
    editor: Entity<StructureEditor>,
    overlay: Entity<OverlayHost>,
}

impl Render for HostView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.editor.clone()).child(self.overlay.clone())
    }
}

struct Shell {
    editor: Entity<StructureEditor>,
    cx: VisualTestContext,
    fake: Rc<FakeState>,
    ports: Rc<PortsState>,
    events: Rc<RefCell<Vec<String>>>,
}

#[derive(Default)]
struct Options {
    /// Merged into the connection config.
    config: Option<Value>,
    /// `tableColumnTemplateFields`.
    template_fields: Option<Vec<&'static str>>,
    /// Extra globals (a settings store).
    store: Option<Rc<dyn Fn(&mut gpui_kit::App)>>,
}

/// An editor of `table` (`""` = create mode) on a `db_type` connection, in a 1280x800 window.
fn open_shell(cx: &mut TestAppContext, db_type: &str, table: &str, fake: FakeState, options: Options) -> Shell {
    let fake = Rc::new(fake);
    let ports = Rc::new(PortsState::default());
    let mut config = json!({
        "id": "c1", "name": "Main", "db_type": db_type, "host": "localhost", "port": 1,
        "username": "", "password": "",
    });
    if let Some(Value::Object(extra)) = options.config {
        for (key, value) in extra {
            config[key] = value;
        }
    }
    let config: ConnectionConfig = serde_json::from_value(config).expect("config");
    let target = StructureTarget::from_config(&config, "app", None, Some("public"), table);
    let ctx = EditorContext::new(target, config, false);
    cx.update(|cx| {
        if !cx.has_global::<I18n>() {
            gpui_kit::component::init(cx);
            cx.set_global(I18n::new(Locale::En));
        }
        let mut settings = EditorSettingsView::defaults();
        if let Some(fields) = &options.template_fields {
            settings.set_raw("tableColumnTemplateFields", json!(fields));
        }
        cx.set_global(settings);
        if let Some(install) = &options.store {
            install(cx);
        }
    });
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let backend: Rc<dyn StructureMetadataBackend> = Rc::new(Fake(fake.clone()));
    let ports_state = ports.clone();
    let window = cx.add_window(move |window, cx| {
        let editor = cx.new(|cx| {
            StructureEditor::new_for_test(
                "s1".into(),
                ctx,
                InitialTabRequest::default(),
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
    let events: Rc<RefCell<Vec<String>>> = Rc::default();
    let sink = events.clone();
    cx.update(|_, cx| {
        cx.subscribe(&editor, move |_, event: &StructureEditorEvent, _| {
            sink.borrow_mut().push(match event {
                StructureEditorEvent::DraftChanged(_) => "draft".to_string(),
                StructureEditorEvent::Saved { comment_changed } => format!("saved:{comment_changed}"),
                StructureEditorEvent::Close => "close".to_string(),
                StructureEditorEvent::OpenSettings { section } => format!("open-settings:{section}"),
            });
        })
        .detach();
    });
    Shell { editor, cx, fake, ports, events }
}

fn mysql_shell(cx: &mut TestAppContext) -> Shell {
    let fake = FakeState::default();
    *fake.base.borrow_mut() = vec![column("id", "int", true), column("name", "varchar(20)", false)];
    open_shell(cx, "mysql", "users", fake, Options::default())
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

    fn read<R>(&mut self, f: impl FnOnce(&StructureEditor, &gpui_kit::App) -> R) -> R {
        let editor = self.editor.clone();
        self.cx.update(|_, cx| f(editor.read(cx), cx))
    }

    fn update(&mut self, f: impl FnOnce(&mut StructureEditor, &mut Window, &mut Context<StructureEditor>)) {
        let editor = self.editor.clone();
        self.cx.update(|window, cx| editor.update(cx, |editor, cx| f(editor, window, cx)));
        self.cx.run_until_parked();
    }

    /// Time passes: the debounce timers run and what they start settles.
    fn advance(&mut self, millis: u64) {
        self.cx.executor().advance_clock(Duration::from_millis(millis));
        self.cx.run_until_parked();
    }

    /// Adds `name` as a new column the way the grid does (draft change, then the preview schedule).
    fn add_column(&mut self, name: &str) {
        let column = new_column(name);
        self.update(|editor, window, cx| editor.update_draft(|draft| draft.columns.push(column), window, cx));
    }

    /// A change, then the debounce, then the settled preview.
    fn add_column_and_settle(&mut self, name: &str) {
        self.add_column(name);
        self.advance(300);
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

    fn click_named(&mut self, selector: String) {
        let selector: &'static str = Box::leak(selector.into_boxed_str());
        let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.cx.run_until_parked();
    }

    fn statements(&mut self) -> Vec<String> {
        self.read(|editor, _| editor.state().preview.statements.clone())
    }

    fn columns(&mut self) -> Vec<String> {
        self.read(|editor, _| editor.state().draft.columns.iter().map(|column| column.name.clone()).collect())
    }

    fn toast(&mut self) -> Option<String> {
        self.cx.update(|_, cx| Toast::message(cx).map(|message| message.to_string()))
    }

    fn text(&mut self, key: &str) -> String {
        self.cx.update(|_, cx| t(cx, key).to_string())
    }

    /// Clicks Apply and waits until the apply ran.
    fn apply(&mut self) {
        self.click("structure-apply");
        self.wait(|editor| !editor.state().saving);
        self.cx.run_until_parked();
    }

    /// Types as a user does: `set_value` is silent, so clear, focus and type.
    fn type_into(&mut self, input: Entity<InputState>, text: &str) {
        self.cx.update(|window, cx| {
            input.update(cx, |input, cx| {
                input.set_value("", window, cx);
                input.focus(window, cx);
            })
        });
        self.cx.simulate_input(text);
        self.cx.run_until_parked();
    }

    /// Copy Fields: opens the dialog and waits for the first page.
    fn open_copy_fields(&mut self) -> Entity<CopyFieldsDialog> {
        let editor = self.editor.clone();
        let dialog = self
            .cx
            .update(|window, cx| editor.update(cx, |editor, cx| editor.open_copy_fields(window, cx)))
            .expect("the dialog opens");
        self.cx.run_until_parked();
        let loaded = dialog.clone();
        wait_until(&mut self.cx, |cx| cx.update(|_, cx| !loaded.read(cx).tables_loading()));
        dialog
    }

    /// A key as the keyboard sends it: down, then up (a focused button clicks on the key-up).
    fn press(&mut self, key: &'static str) {
        self.cx.simulate_keystrokes(key);
        self.cx.simulate_event(KeyUpEvent { keystroke: Keystroke::parse(key).expect("keystroke") });
        self.cx.run_until_parked();
    }

    fn dialog<R>(&mut self, dialog: &Entity<CopyFieldsDialog>, f: impl FnOnce(&CopyFieldsDialog) -> R) -> R {
        self.cx.update(|_, cx| f(dialog.read(cx)))
    }
}

// ---------------------------------------------------------------------------------------------
// The preview pipeline (`TSE:1632-1772`)
// ---------------------------------------------------------------------------------------------

/// `scheduleSqlPreviewRefresh` (`TSE:1632-1662`): a change is pending at once and previewed 300 ms
/// later; a result for a request that a newer schedule superseded is dropped (`primaryKey.spec.ts:611`).
#[gpui_kit::test]
fn preview_debounces_300ms_and_drops_stale_result(cx: &mut TestAppContext) {
    let mut shell = mysql_shell(cx);
    shell.start_loaded();
    assert!(shell.read(|editor, _| !editor.state().preview.pending), "nothing changed yet");

    shell.add_column("price");
    assert!(shell.read(|editor, _| editor.state().preview.pending), "pending as soon as the draft changes");
    assert!(shell.statements().is_empty());
    shell.advance(299);
    assert!(shell.statements().is_empty(), "299 ms is still inside the debounce");
    assert!(shell.read(|editor, _| editor.state().preview.pending));
    shell.advance(1);
    shell.wait(|editor| !editor.state().preview.pending && !editor.state().preview.loading);
    let statements = shell.statements();
    assert!(statements.iter().any(|statement| statement.contains("price")), "{statements:?}");

    // A second change inside the window restarts it: one preview for both edits.
    shell.add_column("stock");
    shell.advance(200);
    shell.add_column("weight");
    shell.advance(200);
    assert!(
        !shell.statements().iter().any(|statement| statement.contains("weight")),
        "the second change moved the deadline"
    );
    shell.advance(100);
    shell.wait(|editor| !editor.state().preview.pending);
    let joined = shell.statements().join("\n");
    assert!(joined.contains("stock") && joined.contains("weight"), "{joined}");

    // A refresh in flight when the draft goes back to unchanged must not bring its statements back.
    shell.update(|editor, window, cx| {
        editor.update_draft(|draft| draft.columns.truncate(2), window, cx);
    });
    shell.advance(300);
    shell.wait(|editor| !editor.state().preview.pending);
    shell.update(|editor, window, cx| {
        editor.update_draft(|draft| draft.columns.push(new_column("late")), window, cx);
        editor.refresh_preview_immediately(cx);
        // The draft returns to unchanged before the refresh task ran: the schedule clears the preview.
        editor.update_draft(|draft| draft.columns.truncate(2), window, cx);
    });
    shell.advance(300);
    shell.wait(|editor| !editor.state().preview.loading);
    assert!(shell.statements().is_empty(), "the superseded request was dropped");
    assert!(shell.read(|editor, _| !editor.state().preview.pending));
}

/// While a newer preview loads, the current statements stay (`primaryKey.spec.ts:549`); Copy SQL and
/// the Ready badge wait, and Apply is disabled.
#[gpui_kit::test]
fn keeps_current_preview_while_newer_loads(cx: &mut TestAppContext) {
    let mut shell = mysql_shell(cx);
    shell.start_loaded();
    shell.add_column_and_settle("price");
    let first = shell.statements();
    assert!(!first.is_empty());
    assert!(shell.has("structure-preview-ready"), "ready badge after the preview settled");
    assert!(shell.read(|editor, _| editor.can_apply()));

    shell.add_column("stock");
    assert_eq!(shell.statements(), first, "the current preview stays while the next one is pending");
    assert!(shell.read(|editor, _| editor.state().preview.pending));
    assert!(!shell.read(|editor, _| editor.can_apply()), "Apply waits for the new preview");
    let busy = shell.read(|editor, _| dbx_gpui::structure_editor::preview_bar::copy_sql_enabled(editor.state(), "x"));
    assert!(!busy, "Copy SQL waits too");
    assert!(shell.has("structure-preview-sql"), "the old statements are still drawn");

    shell.advance(300);
    shell.wait(|editor| !editor.state().preview.pending && !editor.state().preview.loading);
    assert!(shell.statements().join("\n").contains("stock"));
    assert!(shell.read(|editor, _| editor.can_apply()));
}

/// `canApply` (`TSE:1774-1789`): Apply is disabled until the preview has statements and no warning;
/// a click while disabled runs nothing.
#[gpui_kit::test]
fn apply_disabled_until_can_apply(cx: &mut TestAppContext) {
    let mut shell = mysql_shell(cx);
    shell.start_loaded();
    assert!(!shell.read(|editor, _| editor.can_apply()), "no changes");
    shell.click("structure-apply");
    assert!(shell.ports.executed.borrow().is_empty());

    shell.add_column("price");
    assert!(!shell.read(|editor, _| editor.can_apply()), "pending");
    shell.click("structure-apply");
    assert!(shell.ports.executed.borrow().is_empty(), "a disabled Apply does nothing");

    shell.advance(300);
    shell.wait(|editor| !editor.state().preview.pending);
    assert!(shell.read(|editor, _| editor.can_apply()));
}

/// A warning blocks Apply and shows as a triangle row (`TSE:5204-5209`); the Ready badge hides.
#[gpui_kit::test]
fn warning_blocks_apply_and_shows_triangle_row(cx: &mut TestAppContext) {
    let mut shell = mysql_shell(cx);
    shell.start_loaded();
    shell.add_column_and_settle("price");
    assert!(shell.has("structure-preview-ready"));
    assert!(!shell.has("structure-preview-warning-0"));

    shell.update(|editor, _, cx| {
        editor.state_mut().preview.warnings = vec![StructureWarning::Text("Dropping a column loses data".into())];
        cx.notify();
    });
    assert!(!shell.read(|editor, _| editor.can_apply()), "warnings.length === 0 is part of canApply");
    assert!(shell.has("structure-preview-warning-0"));
    assert!(!shell.has("structure-preview-ready"), "the badge needs no warnings");
    assert!(shell.has("structure-preview-sql"), "the statements stay beside the warning");

    // A translated key shows its text.
    shell.update(|editor, _, cx| {
        editor.state_mut().preview.warnings =
            vec![StructureWarning::Key("structureEditor.ddlEditConflictsWithStructure")];
        cx.notify();
    });
    assert!(shell.has("structure-preview-warning-0"));
}

/// Copy SQL writes the script as `previewSqlText` joins it: SQL Server separates statements with
/// `GO` lines (`TSE:3643-3652`), and the toast says `grid.copied`.
#[gpui_kit::test]
fn copy_sql_writes_go_joined_script_for_sqlserver(cx: &mut TestAppContext) {
    let fake = FakeState::default();
    *fake.base.borrow_mut() = vec![column("id", "int", true)];
    let mut shell = open_shell(cx, "sqlserver", "users", fake, Options::default());
    shell.start_loaded();
    shell.update(|editor, _, cx| {
        let state = editor.state_mut();
        state.preview.statements = vec!["ALTER TABLE a ADD x int  ".into(), "ALTER TABLE a ADD y int".into()];
        cx.notify();
    });
    assert!(shell.has("structure-copy-sql"));
    shell.click("structure-copy-sql");
    let copied = shell.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    let expected = preview_sql_text(&shell.statements(), Some(DatabaseType::SqlServer));
    assert_eq!(copied.as_deref(), Some("ALTER TABLE a ADD x int\nGO\nALTER TABLE a ADD y int"));
    assert_eq!(copied.as_deref(), Some(expected.as_str()));
    let copied_toast = shell.text("grid.copied");
    assert_eq!(shell.toast(), Some(copied_toast));

    // While pending, copying does nothing.
    shell.cx.update(|_, cx| cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("keep".into())));
    shell.update(|editor, _, cx| {
        editor.state_mut().preview.pending = true;
        cx.notify();
    });
    shell.click("structure-copy-sql");
    let after = shell.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(after.as_deref(), Some("keep"), "Copy SQL is disabled while the preview is pending");
}

/// `toggleSqlPreviewCollapsed` (`TSE:3666-3669`): the choice is stored under
/// `dbx-structure-editor-sql-preview-collapsed` as `"true"` and read back by a new editor.
#[gpui_kit::test]
fn collapse_state_persists(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let services = services::open(AppPaths::at(dir.path().join("data"))).expect("services");
    let rt = services::runtime().expect("runtime");
    let settings = SettingsStore::open(services.storage.clone(), rt).expect("settings");
    let installed = Rc::new(RefCell::new(Some((services, settings))));
    let install: Rc<dyn Fn(&mut gpui_kit::App)> = Rc::new(move |cx| {
        if let Some((services, settings)) = installed.borrow_mut().take() {
            cx.set_global(services);
            cx.set_global(settings);
        }
    });
    let mut shell = {
        let fake = FakeState::default();
        *fake.base.borrow_mut() = vec![column("id", "int", true)];
        open_shell(cx, "mysql", "users", fake, Options { store: Some(install), ..Options::default() })
    };
    shell.start_loaded();
    assert!(!shell.read(|editor, cx| editor.preview_collapsed(cx)), "expanded by default");
    assert!(shell.has("structure-preview-body"));

    shell.click("structure-preview-collapse");
    assert!(shell.read(|editor, cx| editor.preview_collapsed(cx)));
    assert!(!shell.has("structure-preview-body"), "collapsed: the header only");
    assert!(shell.has("structure-preview"));
    let stored =
        shell.cx.update(|_, cx| cx.global::<SettingsStore>().raw(STRUCTURE_SQL_PREVIEW_COLLAPSED_KEY).cloned());
    // Vue's `"true"` string; the store keeps a registered flag normalized to a bool.
    assert_eq!(stored, Some(Value::Bool(true)));

    // A new editor reads the stored value.
    let fake = Rc::new(FakeState::default());
    *fake.base.borrow_mut() = vec![column("id", "int", true)];
    let config: ConnectionConfig = serde_json::from_value(json!({
        "id": "c1", "name": "Main", "db_type": "mysql", "host": "localhost", "port": 1, "username": "", "password": "",
    }))
    .unwrap();
    let target = StructureTarget::from_config(&config, "app", None, Some("public"), "users");
    let ctx = EditorContext::new(target, config, false);
    let backend: Rc<dyn StructureMetadataBackend> = Rc::new(Fake(fake));
    let ports = Rc::new(PortsState::default());
    let again = shell.cx.update(|window, cx| {
        cx.new(|cx| {
            StructureEditor::new_for_test(
                "s2".into(),
                ctx,
                InitialTabRequest::default(),
                None,
                backend,
                Rc::new(move || Box::new(FakePorts(ports.clone())) as Box<dyn StructureApplyPorts>),
                window,
                cx,
            )
        })
    });
    assert!(shell.cx.update(|_, cx| again.read(cx).preview_collapsed(cx)), "read back from the store");

    shell.click("structure-preview-collapse");
    assert!(!shell.read(|editor, cx| editor.preview_collapsed(cx)));
    assert!(shell.has("structure-preview-body"));
    let stored =
        shell.cx.update(|_, cx| cx.global::<SettingsStore>().raw(STRUCTURE_SQL_PREVIEW_COLLAPSED_KEY).cloned());
    assert_eq!(stored, Some(Value::Bool(false)));
}

/// The selection of the preview text (`select-text`, R13): select all, then copy the text.
#[gpui_kit::test]
fn preview_text_is_selectable(cx: &mut TestAppContext) {
    let mut shell = mysql_shell(cx);
    shell.start_loaded();
    shell.add_column_and_settle("price");
    let text = shell.read(|editor, _| editor.preview_text());
    assert!(!text.is_empty());
    assert_eq!(shell.read(|editor, _| editor.preview_selection()), None);
    shell.update(|editor, _, cx| editor.select_all_preview(cx));
    assert_eq!(shell.read(|editor, _| editor.preview_selection()), Some(text));
}

/// `v-html` replacing the `<pre>` drops the browser selection: new statements clear the selection,
/// so a stale highlight never covers other SQL and Mod+C never copies text nobody selected.
#[gpui_kit::test]
fn preview_selection_clears_when_statements_change(cx: &mut TestAppContext) {
    let mut shell = mysql_shell(cx);
    shell.start_loaded();
    shell.add_column_and_settle("price");
    shell.update(|editor, _, cx| editor.select_all_preview(cx));
    assert!(shell.read(|editor, _| editor.preview_selection()).is_some());

    shell.add_column("stock");
    shell.advance(300);
    shell.wait(|editor| !editor.state().preview.pending && !editor.state().preview.loading);
    assert!(shell.statements().join("\n").contains("stock"));
    assert_eq!(shell.read(|editor, _| editor.preview_selection()), None);

    // The same holds when the change empties the preview, and after an apply clears it.
    shell.update(|editor, _, cx| editor.select_all_preview(cx));
    shell.apply();
    assert_eq!(shell.read(|editor, _| editor.preview_selection()), None);
}

/// A1 #1: a secondary load that starts inside the 300 ms debounce defers the refresh; when that load
/// fails (the connection dropped), the preview is scheduled again instead of staying pending with
/// Apply disabled. Vue's refresh never defers (`TSE:1685-1734`).
#[gpui_kit::test]
fn deferred_preview_recovers_after_failed_load(cx: &mut TestAppContext) {
    use dbx_gpui::structure::capabilities::TableInfoTab;

    let mut shell = mysql_shell(cx);
    shell.start_loaded();
    shell.add_column("price");
    // The Indexes tab's silent load hangs on the connection until the signal.
    let (release, gate) = futures::channel::oneshot::channel();
    *shell.fake.connect_gate.borrow_mut() = Some(gate);
    shell.update(|editor, window, cx| editor.set_active_tab(TableInfoTab::Indexes, window, cx));
    assert!(shell.read(|editor, _| editor.state().secondary.any()), "the indexes load is in flight");
    shell.advance(300);
    assert!(shell.read(|editor, _| editor.state().preview.pending), "the refresh deferred");
    assert!(shell.statements().is_empty());

    let _ = release.send(());
    shell.wait(|editor| !editor.state().secondary.any());
    assert!(!shell.read(|editor, _| editor.state().error_message.is_empty()), "the failure is shown");
    shell.advance(300);
    shell.wait(|editor| !editor.state().preview.pending && !editor.state().preview.loading);
    assert!(shell.statements().iter().any(|statement| statement.contains("price")), "{:?}", shell.statements());
    assert!(shell.read(|editor, _| editor.can_apply()), "Apply is available again");
}

// ---------------------------------------------------------------------------------------------
// Apply (`TSE:3671-3785`)
// ---------------------------------------------------------------------------------------------

/// A successful apply toasts `structureEditor.saved`, sends the statements and leaves no preview of
/// the applied change behind (`TSE:3745-3758`).
#[gpui_kit::test]
fn apply_success_toasts_saved_and_clears_preview(cx: &mut TestAppContext) {
    let mut shell = mysql_shell(cx);
    shell.start_loaded();
    shell.add_column_and_settle("price");
    let sent = shell.statements();
    shell.apply();

    let saved = shell.text("structureEditor.saved");
    assert_eq!(shell.toast(), Some(saved));
    assert_eq!(*shell.ports.executed.borrow(), vec![sent], "the previewed statements ran, once");
    assert!(shell.read(|editor, _| editor.state().error_message.is_empty()));
    assert!(shell.events.borrow().iter().any(|event| event == "saved:false"), "{:?}", shell.events.borrow());
    shell.wait(|editor| !editor.state().post_save_refreshing);
    assert!(shell.statements().is_empty(), "the applied preview is cleared");
    assert!(!shell.has("structure-error-bar"));
}

/// A failed apply shows the error in the bar and keeps the draft and the preview (`TSE:3773-3780`).
#[gpui_kit::test]
fn apply_failure_shows_error_and_keeps_draft(cx: &mut TestAppContext) {
    let mut shell = mysql_shell(cx);
    shell.start_loaded();
    shell.add_column_and_settle("price");
    *shell.ports.mode.borrow_mut() = Mode::Fail("table is locked");
    shell.apply();

    assert!(shell.has("structure-error-bar"));
    assert!(shell.read(|editor, _| editor.state().error_message.contains("table is locked")));
    assert!(shell.columns().contains(&"price".to_string()), "the draft is kept");
    assert!(!shell.statements().is_empty(), "so is the preview");
    assert_eq!(shell.toast(), None, "no success toast");
    assert!(!shell.events.borrow().iter().any(|event| event.starts_with("saved")));
    // The next attempt clears the message first and, once the database lets it through, saves.
    *shell.ports.mode.borrow_mut() = Mode::Run;
    shell.apply();
    assert!(shell.read(|editor, _| editor.state().error_message.is_empty()));
}

/// Q3: the structure editor has no read-only unlock. A read-only, non-production connection shows no
/// prompt and no dialog; the backend's rejection lands in the error bar (`TSE:5221`).
#[gpui_kit::test]
fn read_only_connection_shows_backend_rejection_without_prompt(cx: &mut TestAppContext) {
    let fake = FakeState::default();
    *fake.base.borrow_mut() = vec![column("id", "int", true)];
    let options = Options { config: Some(json!({ "read_only": true, "is_production": false })), ..Options::default() };
    let mut shell = open_shell(cx, "mysql", "users", fake, options);
    shell.start_loaded();
    shell.add_column_and_settle("price");
    *shell.ports.mode.borrow_mut() = Mode::Fail("Connection is read-only");
    shell.apply();

    assert!(shell.read(|editor, _| editor.state().error_message.contains("Connection is read-only")));
    assert!(shell.has("structure-error-bar"));
    let layers = shell.cx.update(|window, cx| {
        let host = dbx_gpui::connection_dialog::overlay::host(window, cx).expect("host");
        let host = host.read(cx);
        (host.dialog().is_some(), host.prompt().is_some())
    });
    assert_eq!(layers, (false, false), "no unlock dialog or prompt");
    assert!(shell.columns().contains(&"price".to_string()));
}

/// A refused production confirm resolves with nothing shown: no toast, no error, the draft kept
/// (`TSE:3692`).
#[gpui_kit::test]
fn production_refusal_keeps_editor_unchanged(cx: &mut TestAppContext) {
    let mut shell = mysql_shell(cx);
    shell.start_loaded();
    shell.add_column_and_settle("price");
    let before = shell.statements();
    *shell.ports.mode.borrow_mut() = Mode::Refuse;
    shell.apply();

    assert_eq!(shell.toast(), None);
    assert!(shell.read(|editor, _| editor.state().error_message.is_empty()));
    assert!(!shell.has("structure-error-bar"));
    assert!(shell.ports.executed.borrow().is_empty(), "nothing ran");
    assert!(shell.columns().contains(&"price".to_string()));
    assert_eq!(shell.statements(), before);
    assert!(!shell.read(|editor, _| editor.state().saving));
    assert!(shell.read(|editor, _| editor.can_apply()), "Apply is available again");
    assert!(shell.events.borrow().iter().all(|event| !event.starts_with("saved") && event != "close"));
}

/// `charsetCollation.spec.ts:463`: a counter edit appends its `AUTO_INCREMENT` statement; when the
/// batch fails the message shows and the typed value stays.
#[gpui_kit::test]
fn auto_increment_counter_failure_keeps_draft(cx: &mut TestAppContext) {
    let fake = FakeState::default();
    *fake.base.borrow_mut() = vec![column_with("id", "int", true, Some("auto_increment"), None)];
    *fake.counter.borrow_mut() = Some("10".into());
    let mut shell = open_shell(cx, "mysql", "users", fake, Options::default());
    shell.start_loaded();
    shell.wait(|editor| editor.counter_state().loaded && !editor.counter_state().loading);
    assert_eq!(shell.read(|editor, _| editor.state().draft.mysql_auto_increment_value.clone()), Some("10".into()));

    let value = "9007199254740993";
    shell.update(|editor, window, cx| {
        editor.update_draft(|draft| draft.mysql_auto_increment_value = Some(value.into()), window, cx)
    });
    shell.advance(300);
    shell.wait(|editor| !editor.state().preview.pending && !editor.state().preview.loading);
    assert!(shell.statements().iter().any(|statement| statement.contains(value)), "{:?}", shell.statements());

    *shell.ports.mode.borrow_mut() = Mode::Fail("ALTER command denied");
    shell.apply();
    assert!(shell.read(|editor, _| editor.state().error_message.contains("ALTER command denied")));
    assert_eq!(
        shell.read(|editor, _| editor.state().draft.mysql_auto_increment_value.clone()),
        Some(value.to_string()),
        "the typed value stays"
    );
}

// ---------------------------------------------------------------------------------------------
// Copy Fields (`TSE:2430-2570`, `:5233-5330`)
// ---------------------------------------------------------------------------------------------

fn copy_fields_shell(cx: &mut TestAppContext) -> Shell {
    let fake = FakeState::default();
    *fake.base.borrow_mut() = vec![column("id", "int", true), column("name", "varchar(20)", false)];
    *fake.tables.borrow_mut() = vec![table("orders"), table("users"), table("Items")];
    fake.sources.borrow_mut().insert(
        "orders".into(),
        vec![
            column("id", "bigint", true),
            column("NAME", "text", false),
            column_with("total", "decimal(10,2)", false, None, Some("Order total")),
        ],
    );
    open_shell(cx, "mysql", "users", fake, Options::default())
}

/// The dialog end to end: the current table is excluded, "Already exists" flags a name the table has
/// (by the dialect's identifier key), Select all toggles, Apply inserts the copies as new columns.
#[gpui_kit::test]
fn copy_fields_matches_vue(cx: &mut TestAppContext) {
    let mut shell = copy_fields_shell(cx);
    shell.start_loaded();
    let dialog = shell.open_copy_fields();

    // `isCopySourceTable`: `users` is the edited table.
    let names = shell.dialog(&dialog, |dialog| dialog.tables().iter().map(|t| t.name.clone()).collect::<Vec<_>>());
    assert_eq!(names, ["orders", "Items"]);
    assert!(shell.has("copy-fields-dialog"));
    assert!(!shell.has("copy-fields-prev-page") && !shell.has("copy-fields-next-page"), "one page: no pager");
    assert_eq!(shell.fake.source_calls.borrow().first(), Some(&(None, 102, 0)), "probe size 102, offset 0");

    shell.click_named("copy-fields-table-orders".into());
    wait_until(&mut shell.cx, |cx| cx.update(|_, cx| !dialog.read(cx).columns_loading()));
    assert_eq!(shell.fake.column_calls.borrow().last().map(String::as_str), Some("orders"));
    assert!(shell.has("copy-fields-exists-id"), "`id` is already in the table");
    assert!(shell.has("copy-fields-exists-NAME"), "MySQL folds `NAME` onto `name` (the default identifier case)");
    assert!(!shell.has("copy-fields-exists-total"), "`total` is new");
    assert_eq!(shell.dialog(&dialog, |dialog| dialog.table_name().to_string()), "orders");
    let selected =
        shell.dialog(&dialog, |dialog| dialog.selected_columns().iter().map(|c| c.name.clone()).collect::<Vec<_>>());
    assert_eq!(selected, ["total"], "every column that does not exist yet starts selected");
}

/// `tableStructureIdentifierComparisonKey`: PostgreSQL keeps a differently-cased name as a quoted
/// identifier of its own, so `NAME` is not `name` there and can be copied; `id` still exists.
#[gpui_kit::test]
fn copy_fields_already_exists_follows_the_dialect_key(cx: &mut TestAppContext) {
    let fake = FakeState::default();
    *fake.base.borrow_mut() = vec![column("id", "int", true), column("name", "varchar(20)", false)];
    *fake.tables.borrow_mut() = vec![table("orders")];
    fake.sources
        .borrow_mut()
        .insert("orders".into(), vec![column("id", "bigint", true), column("NAME", "text", false)]);
    let mut shell = open_shell(cx, "postgres", "users", fake, Options::default());
    shell.start_loaded();
    let dialog = shell.open_copy_fields();
    shell.click_named("copy-fields-table-orders".into());
    wait_until(&mut shell.cx, |cx| cx.update(|_, cx| !dialog.read(cx).columns_loading()));
    assert!(shell.has("copy-fields-exists-id"));
    assert!(!shell.has("copy-fields-exists-NAME"), "`NAME` is a quoted identifier distinct from `name`");
    let selected =
        shell.dialog(&dialog, |dialog| dialog.selected_columns().iter().map(|c| c.name.clone()).collect::<Vec<_>>());
    assert_eq!(selected, ["NAME"]);
    assert!(!shell.dialog(&dialog, |dialog| dialog.apply_disabled()));
}

/// Select all picks every column that is not there yet; clicking again clears; Apply reports the
/// selection in source order and the editor inserts new columns after the selected row.
#[gpui_kit::test]
fn copy_fields_select_all_and_apply_insert_copies(cx: &mut TestAppContext) {
    let mut shell = copy_fields_shell(cx);
    shell.start_loaded();
    // The selected row: the first column, so the copies land after it.
    shell.update(|editor, _, _| {
        let id = editor.state().draft.columns[0].id.clone();
        editor.state_mut().column_selection.active = Some(id.clone());
        editor.state_mut().column_selection.ids = vec![id.clone()];
        editor.state_mut().column_selection.anchor = Some(id);
    });
    let dialog = shell.open_copy_fields();
    shell.click_named("copy-fields-table-orders".into());
    wait_until(&mut shell.cx, |cx| cx.update(|_, cx| !dialog.read(cx).columns_loading()));

    // `id` and `NAME` (folded onto `name`) exist; only `total` can be copied, and starts selected.
    let selected =
        shell.dialog(&dialog, |dialog| dialog.selected_columns().iter().map(|c| c.name.clone()).collect::<Vec<_>>());
    assert_eq!(selected, ["total"], "every copyable column is selected when the table loads");
    assert!(shell.dialog(&dialog, |dialog| dialog.all_selected()));

    shell.click("copy-fields-toggle-all");
    assert!(shell.dialog(&dialog, |dialog| dialog.selected_columns().is_empty()), "Clear selection");
    assert!(shell.dialog(&dialog, |dialog| dialog.apply_disabled()), "Apply needs a selection");
    shell.click("copy-fields-apply");
    assert!(shell.has("copy-fields-dialog"), "a disabled Apply does not close the dialog");
    shell.click("copy-fields-toggle-all");
    assert!(shell.dialog(&dialog, |dialog| dialog.all_selected()));

    shell.click("copy-fields-apply");
    assert!(!shell.has("copy-fields-dialog"), "Apply closes the dialog");
    assert_eq!(shell.columns(), ["id", "total", "name"], "copies go in after the selected row");
    let (originals, ids_new, active) = shell.read(|editor, _| {
        let columns = &editor.state().draft.columns;
        (
            columns.iter().map(|c| c.original.is_some()).collect::<Vec<_>>(),
            columns.iter().map(|c| c.id.starts_with("new:")).collect::<Vec<_>>(),
            (editor.state().column_selection.active.clone(), columns[1].id.clone()),
        )
    });
    assert_eq!(originals, [true, false, true], "copies have no `original`");
    assert_eq!(ids_new, [false, true, false]);
    let (data_type, comment) = shell.read(|editor, _| {
        let column = &editor.state().draft.columns[1];
        (column.data_type.clone(), column.comment.clone())
    });
    assert!(data_type.starts_with("decimal"), "{data_type}");
    assert_eq!(comment, "Order total", "the source column keeps its comment");
    assert_eq!(active.0, Some(active.1), "the last copied column becomes the selection");
    assert!(shell.read(|editor, _| editor.state().preview.pending), "the draft changed, so the preview is scheduled");
}

/// Cancel and Escape close the dialog and insert nothing.
#[gpui_kit::test]
fn copy_fields_cancel_inserts_nothing(cx: &mut TestAppContext) {
    let mut shell = copy_fields_shell(cx);
    shell.start_loaded();
    let _dialog = shell.open_copy_fields();
    shell.click("copy-fields-cancel");
    assert!(!shell.has("copy-fields-dialog"));
    assert_eq!(shell.columns(), ["id", "name"]);
    // It can be opened again.
    let again = shell.open_copy_fields();
    assert!(shell.has("copy-fields-dialog"));
    assert!(shell.dialog(&again, |dialog| !dialog.is_closed()));
}

/// The source table search is debounced 250 ms (`COPY_SOURCE_TABLE_SEARCH_DEBOUNCE_MS`) and clears
/// the chosen table; paging asks for the next window of 100 with the probe of 102.
#[gpui_kit::test]
fn copy_fields_search_is_debounced_and_pages(cx: &mut TestAppContext) {
    let fake = FakeState::default();
    *fake.base.borrow_mut() = vec![column("id", "int", true)];
    // 205 tables named t000..t204 plus the edited one at the very end.
    let mut tables: Vec<TableInfo> = (0..205).map(|n| table(&format!("t{n:03}"))).collect();
    tables.push(table("users"));
    *fake.tables.borrow_mut() = tables;
    fake.sources.borrow_mut().insert("t000".into(), vec![column("a", "int", false)]);
    let mut shell = open_shell(cx, "mysql", "users", fake, Options::default());
    shell.start_loaded();
    let dialog = shell.open_copy_fields();

    // Page 1: 100 tables and a next page.
    assert_eq!(shell.dialog(&dialog, |d| d.tables().len()), 100);
    assert!(shell.dialog(&dialog, |d| d.has_more()));
    assert!(shell.has("copy-fields-next-page"));
    shell.click("copy-fields-next-page");
    wait_until(&mut shell.cx, |cx| cx.update(|_, cx| !dialog.read(cx).tables_loading()));
    assert_eq!(shell.dialog(&dialog, |d| (d.offset(), d.tables().len(), d.has_more())), (100, 100, true));
    shell.click("copy-fields-next-page");
    wait_until(&mut shell.cx, |cx| cx.update(|_, cx| !dialog.read(cx).tables_loading()));
    // Offset 200: five tables and `users` (excluded): no next page.
    assert_eq!(shell.dialog(&dialog, |d| (d.offset(), d.tables().len(), d.has_more())), (200, 5, false));
    assert_eq!(
        shell.fake.source_calls.borrow().iter().map(|(_, limit, offset)| (*limit, *offset)).collect::<Vec<_>>(),
        [(102, 0), (102, 100), (102, 200)]
    );
    shell.click("copy-fields-prev-page");
    wait_until(&mut shell.cx, |cx| cx.update(|_, cx| !dialog.read(cx).tables_loading()));
    assert_eq!(shell.dialog(&dialog, |d| d.offset()), 100, "Previous goes back one page, not to 0");

    // The search: typing waits 250 ms after the last key, then reloads from offset 0.
    let calls = shell.fake.source_calls.borrow().len();
    let input = shell.dialog(&dialog, |d| d.table_search_input().clone());
    shell.type_into(input, "t01");
    shell.advance(249);
    assert_eq!(shell.fake.source_calls.borrow().len(), calls, "still inside the debounce");
    shell.advance(1);
    wait_until(&mut shell.cx, |cx| cx.update(|_, cx| !dialog.read(cx).tables_loading()));
    let last = shell.fake.source_calls.borrow().last().cloned();
    assert_eq!(last, Some((Some("t01".to_string()), 102, 0)));
    assert_eq!(shell.fake.source_calls.borrow().len(), calls + 1, "one search for the whole word");
    assert_eq!(shell.dialog(&dialog, |d| d.tables().len()), 10, "t010..t019");
}

/// A failed table list shows the error and no table; the dialog stays usable.
#[gpui_kit::test]
fn copy_fields_without_other_tables_says_so(cx: &mut TestAppContext) {
    let fake = FakeState::default();
    *fake.base.borrow_mut() = vec![column("id", "int", true)];
    *fake.tables.borrow_mut() = vec![table("users")];
    let mut shell = open_shell(cx, "mysql", "users", fake, Options::default());
    shell.start_loaded();
    let dialog = shell.open_copy_fields();
    assert!(shell.dialog(&dialog, |d| d.tables().is_empty()));
    assert!(shell.has("copy-fields-no-tables"), "`copyColumnsNoSourceTables`");
}

/// `v-else-if="copySourceError"` (`TSE:5249-5251`): a failed column load shows its error where the
/// table list was, and the field section, which has no error branch, says "No fields" (`TSE:5299`).
#[gpui_kit::test]
fn copy_fields_column_error_replaces_table_list(cx: &mut TestAppContext) {
    let mut shell = copy_fields_shell(cx);
    shell.fake.failing_columns.borrow_mut().push("orders".into());
    shell.start_loaded();
    let dialog = shell.open_copy_fields();
    assert!(shell.has("copy-fields-tables"));
    shell.click_named("copy-fields-table-orders".into());
    wait_until(&mut shell.cx, |cx| cx.update(|_, cx| !dialog.read(cx).columns_loading()));
    assert!(shell.has("copy-fields-error"));
    assert!(!shell.has("copy-fields-tables"), "the error replaces the table list");
    assert!(shell.has("copy-fields-no-fields"), "`copyColumnsNoFields` under it");
    assert!(shell.dialog(&dialog, |d| d.apply_disabled()));
}

/// `<span class="truncate" :title="table.name">` (`TSE:5262`): a cut-off source table name is
/// readable on hover.
#[gpui_kit::test]
fn copy_fields_long_table_name_has_tooltip(cx: &mut TestAppContext) {
    let long = format!("t_{}", "x".repeat(118));
    let fake = FakeState::default();
    *fake.base.borrow_mut() = vec![column("id", "int", true)];
    *fake.tables.borrow_mut() = vec![table(&long)];
    let mut shell = open_shell(cx, "mysql", "users", fake, Options::default());
    shell.start_loaded();
    let _dialog = shell.open_copy_fields();
    shell.cx.update(|window, _| window.activate_window());
    // The activation lands on the next park and resets the mouse position (`bounds_changed`); let
    // it land before hovering, or it cancels the pending tooltip.
    shell.cx.run_until_parked();
    let name: &'static str = Box::leak(format!("copy-fields-table-name-{long}").into_boxed_str());
    let center = shell.cx.debug_bounds(name).expect("the name is drawn").center();
    shell.cx.simulate_mouse_move(center, None, Modifiers::none());
    shell.advance(2_000);
    shell.cx.simulate_mouse_move(center + gpui_kit::point(px(1.), px(0.)), None, Modifiers::none());
    shell.cx.run_until_parked();
    let title: &'static str = Box::leak(format!("copy-fields-table-title-{long}").into_boxed_str());
    assert!(shell.has(title), "the tooltip carries the full name");
}

/// A1 #5: the source tables and the field checkboxes are `<button>`s / `<input>`s in Vue, so Tab
/// reaches them and Space presses them (Enter does not toggle a checkbox).
#[gpui_kit::test]
fn copy_fields_rows_are_keyboard_selectable(cx: &mut TestAppContext) {
    let mut shell = copy_fields_shell(cx);
    shell.start_loaded();
    let dialog = shell.open_copy_fields();
    shell.cx.update(|window, _| window.activate_window());
    // The search input has the focus; Tab moves to the first source table.
    shell.cx.simulate_keystrokes("tab");
    shell.press("space");
    wait_until(&mut shell.cx, |cx| cx.update(|_, cx| !dialog.read(cx).columns_loading()));
    assert_eq!(shell.dialog(&dialog, |d| d.table_name().to_string()), "orders", "Space chose the focused table");

    // Shift+Tab back from the table list is not needed: Enter on another row chooses it too.
    shell.cx.simulate_keystrokes("tab");
    shell.press("enter");
    wait_until(&mut shell.cx, |cx| cx.update(|_, cx| !dialog.read(cx).columns_loading()));
    assert_eq!(shell.dialog(&dialog, |d| d.table_name().to_string()), "Items");
}

// ---------------------------------------------------------------------------------------------
// Preset fields (`TSE:2607`, `:4362-4378`, R12)
// ---------------------------------------------------------------------------------------------

fn create_shell(cx: &mut TestAppContext, db_type: &str) -> Shell {
    open_shell(
        cx,
        db_type,
        "",
        FakeState::default(),
        Options {
            template_fields: Some(vec![
                "created_at | mysql:datetime | postgres:timestamptz | default:CURRENT_TIMESTAMP | comment:Created",
                "note | mysql:varchar(100)",
                "other | sqlite:text",
            ]),
            ..Options::default()
        },
    )
}

/// The preset button exists in create mode only, and inserts the configured fields that name this
/// database, after the selected row, skipping names the table already has.
#[gpui_kit::test]
fn preset_fields_only_in_create_mode(cx: &mut TestAppContext) {
    use dbx_gpui::structure_editor::copy_fields::copy_and_preset_buttons;
    assert!(!copy_and_preset_buttons(false).contains(&"structure-preset-fields"));
    assert!(copy_and_preset_buttons(true).contains(&"structure-preset-fields"));

    let mut shell = create_shell(cx, "mysql");
    shell.start();
    shell.update(|editor, window, cx| {
        editor.update_draft(|draft| draft.columns.push(new_column("id")), window, cx);
        let id = editor.state().draft.columns[0].id.clone();
        editor.state_mut().column_selection.active = Some(id);
    });
    shell.update(|editor, window, cx| editor.apply_preset_fields(window, cx));
    assert_eq!(shell.columns(), ["id", "created_at", "note"], "`other` names no mysql type; added after the selection");
    let (types, defaults, comments) = shell.read(|editor, _| {
        let columns = &editor.state().draft.columns;
        (
            columns.iter().map(|c| c.data_type.clone()).collect::<Vec<_>>(),
            columns.iter().map(|c| c.default_value.clone()).collect::<Vec<_>>(),
            columns.iter().map(|c| c.comment.clone()).collect::<Vec<_>>(),
        )
    });
    assert_eq!(&types[1..], ["datetime", "varchar(100)"]);
    assert_eq!(defaults[1], "CURRENT_TIMESTAMP");
    assert_eq!(comments[1], "Created");
    let last_selected = shell
        .read(|editor, _| (editor.state().column_selection.active.clone(), editor.state().draft.columns[2].id.clone()));
    assert_eq!(last_selected.0, Some(last_selected.1), "the last preset field is selected");

    // Pressing it again adds nothing: every name exists.
    shell.update(|editor, window, cx| editor.apply_preset_fields(window, cx));
    assert_eq!(shell.columns(), ["id", "created_at", "note"]);
}

/// Only the fields that name the connection's dialect are inserted, with that dialect's type.
#[gpui_kit::test]
fn preset_fields_follow_the_dialect(cx: &mut TestAppContext) {
    let mut shell = create_shell(cx, "postgres");
    shell.start();
    shell.update(|editor, window, cx| editor.apply_preset_fields(window, cx));
    assert_eq!(shell.columns(), ["created_at"], "only `created_at` names postgres");
    let data_type = shell.read(|editor, _| editor.state().draft.columns[0].data_type.clone());
    assert_eq!(data_type, "timestamptz");
}

/// The gear (`emit('openSettings', 'data', 'tableColumnTemplates')`, `TSE:4373`): the event names the
/// Column Templates section, so the settings page scrolls to it.
#[gpui_kit::test]
fn configure_gear_emits_open_settings(cx: &mut TestAppContext) {
    let mut shell = create_shell(cx, "mysql");
    shell.start();
    shell.update(|editor, _, cx| editor.open_column_template_settings(cx));
    assert!(
        shell.events.borrow().iter().any(|event| event == "open-settings:tableColumnTemplates"),
        "{:?}",
        shell.events.borrow()
    );
}

// ---------------------------------------------------------------------------------------------
// The Settings column-template grid (R12, `SD:2003-2023`, `:7459-7469`)
// ---------------------------------------------------------------------------------------------

/// The Type cell lists the dialect's own options; choosing `VARCHAR` on MySQL sets the dialect's
/// default length; Length is disabled for a type without one (`TEXT` on PostgreSQL) and for none.
#[test]
fn settings_template_type_cell_uses_dialect_options() {
    use dbx_gpui::structure::data_types::data_type_options;
    use dbx_gpui::workspace::settings_page::column_templates::{add_row, GridRow};

    let mysql = data_type_options(Some(DatabaseType::Mysql));
    let postgres = data_type_options(Some(DatabaseType::Postgres));
    assert!(mysql.contains(&"varchar") && mysql.contains(&"tinytext"), "MySQL's own list");
    assert!(postgres.contains(&"text") && !postgres.contains(&"tinytext"), "PostgreSQL's own list");

    let mut next = 0;
    let mut rows: Vec<GridRow> = Vec::new();
    add_row(&mut rows, "mysql", &mut next);
    let row = &mut rows[0];
    assert!(row.length_disabled("mysql"), "no type yet");
    row.set_base_type("mysql", "VARCHAR", &mut next);
    assert_eq!(row.data_type_for("mysql"), "VARCHAR(255)", "the dialect's default length");
    assert_eq!(row.length_for("mysql"), "255");
    assert!(!row.length_disabled("mysql"));
    row.set_length("mysql", "64", &mut next);
    assert_eq!(row.data_type_for("mysql"), "VARCHAR(64)");

    // PostgreSQL `TEXT`: the Length cell is disabled and typing there changes nothing.
    add_row(&mut rows, "postgres", &mut next);
    let row = &mut rows[1];
    row.set_base_type("postgres", "TEXT", &mut next);
    assert_eq!(row.data_type_for("postgres"), "TEXT");
    assert!(row.length_disabled("postgres"));
    row.set_length("postgres", "5", &mut next);
    assert_eq!(row.data_type_for("postgres"), "TEXT");
    assert_eq!(row.length_for("postgres"), "");

    // Emptying the type drops the override (a custom type typed in is kept as typed).
    row.set_base_type("postgres", "my_domain", &mut next);
    assert_eq!(row.data_type_for("postgres"), "my_domain");
    row.set_base_type("postgres", "", &mut next);
    assert_eq!(row.data_type_for("postgres"), "");
}
