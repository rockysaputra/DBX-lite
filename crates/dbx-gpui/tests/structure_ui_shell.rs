//! P3.4 Task 2: the structure editor shell (`TableStructureEditor.vue`, "TSE"): header rows, the
//! in-pane tab strip, the density listbox, the per-tab scroll positions, the loading state. The
//! metadata backend and the apply ports are fakes (`StructureEditor::new_for_test`); nothing here
//! touches the owner's data or the Keychain.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use dbx_core::schema::TablePartitionStatus;
use dbx_core::types::{ColumnInfo, ConstraintInfo, ForeignKeyInfo, IndexInfo, QueryResult, TableInfo, TriggerInfo};
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::query::guarded::Guarded;
use dbx_gpui::query::guards::{Clock, SystemClock};
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::structure::apply::{ApplyExec, StructureApplyPorts};
use dbx_gpui::structure::capabilities::TableInfoTab;
use dbx_gpui::structure::grid_layout::StructureDensity;
use dbx_gpui::structure::metadata::{StructureMetadataBackend, StructureTarget};
use dbx_gpui::structure_editor::state::{ColumnSelection, EditorContext};
use dbx_gpui::structure_editor::tab::InitialTabRequest;
use dbx_gpui::structure_editor::StructureEditor;
use dbx_gpui::workspace::metrics::rem_scale;
use futures::future::LocalBoxFuture;
use gpui_kit::component::input::InputState;
use gpui_kit::{
    point, px, size, AppContext as _, BorrowAppContext as _, Entity, KeyUpEvent, Keystroke, Modifiers, TestAppContext,
    VisualTestContext,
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

fn query_result(value: Value) -> QueryResult {
    let mut value = value;
    value["affected_rows"] = json!(0);
    value["execution_time_ms"] = json!(0);
    serde_json::from_value(value).expect("query result")
}

/// What the fake answers and counts.
#[derive(Default)]
struct FakeState {
    /// `columns` calls, one per load that reaches the backend.
    column_calls: Cell<usize>,
    /// `columns` never answers: the editor stays in its loading state.
    hang: Cell<bool>,
    /// `SHOW ENGINES` fails.
    engine_fails: Cell<bool>,
    /// The owner `table_owner` reports.
    owner: RefCell<Option<String>>,
}

struct Fake(Rc<FakeState>);

impl StructureMetadataBackend for Fake {
    fn ensure_connected(&self, _: &str) -> LocalBoxFuture<'static, Result<(), String>> {
        ok(())
    }
    fn columns(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ColumnInfo>, String>> {
        self.0.column_calls.set(self.0.column_calls.get() + 1);
        if self.0.hang.get() {
            return Box::pin(futures::future::pending());
        }
        ok(vec![column("id", "int", true), column("name", "varchar", false)])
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
        ok(Vec::new())
    }
    fn table_owner(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        ok(self.0.owner.borrow().clone())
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
        sql: String,
        _: Option<usize>,
    ) -> LocalBoxFuture<'static, Result<QueryResult, String>> {
        let fails = self.0.engine_fails.get();
        Box::pin(async move {
            if sql == "SHOW ENGINES" {
                if fails {
                    return Err("access denied".to_string());
                }
                return Ok(query_result(json!({
                    "columns": ["Engine", "Support", "Comment"],
                    "rows": [["InnoDB", "DEFAULT", ""], ["MyISAM", "YES", ""]],
                })));
            }
            if sql.contains("SELECT ENGINE AS engine") {
                return Ok(query_result(json!({ "columns": ["engine"], "rows": [["MyISAM"]] })));
            }
            if sql.contains("rolname") {
                return Ok(query_result(json!({
                    "columns": ["user", "host"],
                    "rows": [["app", "LOGIN"], ["admin", "ROLE"]],
                })));
            }
            Err("no query".to_string())
        })
    }
}

struct NoPorts;

thread_local! {
    /// How many applies reached the guard (each one is refused).
    static GUARDED: Cell<usize> = const { Cell::new(0) };
}

impl StructureApplyPorts for NoPorts {
    fn run_guarded(
        &mut self,
        _: &StructureTarget,
        _: String,
        _: LocalBoxFuture<'static, Result<ApplyExec, String>>,
    ) -> LocalBoxFuture<'static, Guarded<ApplyExec>> {
        GUARDED.with(|count| count.set(count.get() + 1));
        Box::pin(async { Guarded::Cancelled })
    }
    fn list_invalid_indexes(&mut self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        ok(Vec::new())
    }
    fn execute_batch(
        &mut self,
        _: &StructureTarget,
        _: Vec<String>,
        _: u64,
    ) -> LocalBoxFuture<'static, Result<Option<i64>, String>> {
        ok(None)
    }
    fn apply_sqlite(
        &mut self,
        _: &StructureTarget,
        _: dbx_core::table_structure_sql::TableStructureSqlOptions,
        _: String,
    ) -> LocalBoxFuture<'static, Result<Option<i64>, String>> {
        ok(None)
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

struct Shell {
    editor: Entity<StructureEditor>,
    cx: VisualTestContext,
    fake: Rc<FakeState>,
}

/// An editor of `table` (`""` = create mode) on a `db_type` connection, in a 1280x800 window.
fn open_shell(cx: &mut TestAppContext, db_type: &str, table: &str, fake: FakeState) -> Shell {
    let fake = Rc::new(fake);
    let config: ConnectionConfig = serde_json::from_value(json!({
        "id": "c1", "name": "Main", "db_type": db_type, "host": "localhost", "port": 1,
        "username": "", "password": "",
    }))
    .expect("config");
    let target = StructureTarget::from_config(&config, "app", None, Some("public"), table);
    let ctx = EditorContext::new(target, config, false);
    cx.update(|cx| {
        if !cx.has_global::<I18n>() {
            gpui_kit::component::init(cx);
            cx.set_global(I18n::new(Locale::En));
        }
        cx.set_global(EditorSettingsView::defaults());
    });
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let backend: Rc<dyn StructureMetadataBackend> = Rc::new(Fake(fake.clone()));
    let window = cx.add_window(move |window, cx| {
        let editor = cx.new(|cx| {
            StructureEditor::new_for_test(
                "s1".into(),
                ctx,
                InitialTabRequest::default(),
                None,
                backend,
                Rc::new(|| Box::new(NoPorts) as Box<dyn StructureApplyPorts>),
                window,
                cx,
            )
        });
        *out.borrow_mut() = Some(editor.clone());
        gpui_kit::component::Root::new(editor, window, cx)
    });
    let editor = slot.borrow_mut().take().expect("editor");
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1280.), px(800.)));
    Shell { editor, cx, fake }
}

impl Shell {
    /// The first activation (R6), then until the structure has loaded.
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

    fn read<R>(&mut self, f: impl FnOnce(&StructureEditor) -> R) -> R {
        let editor = self.editor.clone();
        self.cx.update(|_, cx| f(editor.read(cx)))
    }

    fn update(
        &mut self,
        f: impl FnOnce(&mut StructureEditor, &mut gpui_kit::Window, &mut gpui_kit::Context<StructureEditor>),
    ) {
        let editor = self.editor.clone();
        self.cx.update(|window, cx| editor.update(cx, |editor, cx| f(editor, window, cx)));
        self.cx.run_until_parked();
    }

    fn has(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.cx.run_until_parked();
    }

    /// Types as a user does: `set_value` is silent (no `Change`), so clear, focus and type.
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
}

// ---------------------------------------------------------------------------------------------
// Header (`TSE:4197-4284`)
// ---------------------------------------------------------------------------------------------

/// `:disabled="loading || saving || ddlLoading"` (`TSE:4202`): a click on Refresh while saving does
/// nothing; once saving is over it reloads the structure from the database.
#[gpui_kit::test]
fn refresh_disabled_while_saving(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", "users", FakeState::default());
    shell.start_loaded();
    assert!(shell.has("structure-refresh"));
    assert!(!shell.read(|editor| editor.refresh_disabled()));

    shell.update(|editor, _, cx| {
        editor.state_mut().saving = true;
        cx.notify();
    });
    assert!(shell.read(|editor| editor.refresh_disabled()));
    let before = shell.fake.column_calls.get();
    shell.click("structure-refresh");
    assert_eq!(shell.fake.column_calls.get(), before, "a disabled Refresh does not reload");

    shell.update(|editor, _, cx| {
        editor.state_mut().saving = false;
        cx.notify();
    });
    assert!(!shell.read(|editor| editor.refresh_disabled()));
    shell.click("structure-refresh");
    shell.wait(|editor| !editor.state().loading);
    assert!(shell.fake.column_calls.get() > before, "Refresh loads the structure again");
}

/// `isTableCommentDisabled` (`TSE:879`, `:4215-4221`): IRIS cannot alter descriptions, so the input is
/// disabled and the Info icon (with its tooltip) shows; MySQL has neither.
#[gpui_kit::test]
fn comment_disabled_with_tooltip_when_unsupported(cx: &mut TestAppContext) {
    let mut iris = open_shell(cx, "iris", "users", FakeState::default());
    iris.start_loaded();
    assert!(iris.read(|editor| editor.comment_disabled()));
    assert!(iris.has("structure-comment-unsupported"), "the info icon carries the tooltip");
    assert!(iris.has("structure-comment-input"));
    drop(iris);

    let mut mysql = open_shell(cx, "mysql", "users", FakeState::default());
    mysql.start_loaded();
    assert!(!mysql.read(|editor| editor.comment_disabled()));
    assert!(!mysql.has("structure-comment-unsupported"));
}

/// `TSE:4208-4211`, `:4202`: create mode adds the table name row and has no Refresh button; the
/// typed name goes into the draft.
#[gpui_kit::test]
fn create_mode_shows_name_input_and_no_refresh(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", "", FakeState::default());
    shell.start();
    assert!(shell.read(|editor| editor.is_create_mode()));
    assert!(shell.has("structure-name-row"));
    assert!(shell.has("structure-new-table-name"));
    assert!(!shell.has("structure-refresh"), "create mode has nothing to reload");
    // The target label has no table (`isCreateMode ? undefined : tableName`).
    assert!(shell.has("structure-target-label"));

    let input = shell.read(|editor| editor.name_input().clone());
    shell.type_into(input, "orders");
    assert_eq!(shell.read(|editor| editor.state().draft.new_table_name.clone()), "orders");

    // An existing table has no name row.
    let mut edit = open_shell(cx, "mysql", "users", FakeState::default());
    edit.start_loaded();
    assert!(!edit.has("structure-name-row"));
}

/// The comment input is bound to the draft both ways (`v-model="tableComment"`): typing updates the
/// draft, a draft change shows in the input.
#[gpui_kit::test]
fn comment_input_follows_the_draft(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", "users", FakeState::default());
    shell.start_loaded();
    let input = shell.read(|editor| editor.comment_input().clone());
    shell.type_into(input.clone(), "people");
    assert_eq!(shell.read(|editor| editor.state().draft.table_comment.clone()), "people");

    shell.update(|editor, window, cx| {
        editor.update_draft(|draft| draft.table_comment = "accounts".to_string(), window, cx);
    });
    let shown = shell.cx.update(|_, cx| input.read(cx).value().to_string());
    assert_eq!(shown, "accounts");
}

/// `TSE:4224-4245`, `:2016-2066`: a MySQL table has the engine row and loads the engines and its own
/// engine; PostgreSQL has the owner row and loads the owner and the roles. Neither shows the other's.
#[gpui_kit::test]
fn engine_and_owner_rows_load_their_fields(cx: &mut TestAppContext) {
    let mut mysql = open_shell(cx, "mysql", "users", FakeState::default());
    mysql.start_loaded();
    assert!(mysql.has("structure-engine-row"));
    assert!(!mysql.has("structure-owner-row"));
    mysql.wait(|editor| !editor.engine_state().loading);
    assert_eq!(mysql.read(|editor| editor.engine_state().options.clone()), ["InnoDB", "MyISAM"]);
    assert_eq!(mysql.read(|editor| editor.state().draft.mysql_table_engine.clone()), "MyISAM");
    assert_eq!(mysql.read(|editor| editor.state().draft.original_mysql_table_engine.clone()), "MyISAM");
    drop(mysql);

    let fake = FakeState { owner: RefCell::new(Some("alice".to_string())), ..FakeState::default() };
    let mut pg = open_shell(cx, "postgres", "users", fake);
    pg.start_loaded();
    assert!(pg.has("structure-owner-row"));
    assert!(!pg.has("structure-engine-row"));
    pg.wait(|editor| !editor.owner_state().loading && !editor.owner_state().roles_loading);
    assert_eq!(pg.read(|editor| editor.state().draft.table_owner.clone()), "alice");
    assert_eq!(pg.read(|editor| editor.state().draft.original_table_owner.clone()), "alice");
    assert_eq!(pg.read(|editor| editor.owner_state().roles.clone()), ["app", "admin"]);
    drop(pg);

    // SQLite has neither.
    let mut sqlite = open_shell(cx, "sqlite", "users", FakeState::default());
    sqlite.start_loaded();
    assert!(!sqlite.has("structure-engine-row"));
    assert!(!sqlite.has("structure-owner-row"));
}

/// `:disabled="... || !!mysqlTableEngineLoadError"` and the destructive icon (`TSE:4234`, `:4239-4244`):
/// a failed engine load keeps the row, shows the error icon and blocks Apply through
/// `mysqlTableEngineLoadError`.
#[gpui_kit::test]
fn engine_load_failure_shows_the_error_icon(cx: &mut TestAppContext) {
    let fake = FakeState::default();
    fake.engine_fails.set(true);
    let mut shell = open_shell(cx, "mysql", "users", fake);
    shell.start_loaded();
    shell.wait(|editor| !editor.engine_state().loading);
    assert_eq!(shell.read(|editor| editor.engine_state().error.clone()), "access denied");
    assert!(shell.read(|editor| editor.state().engine_load_error), "the preview reads the flag");
    assert!(shell.has("structure-engine-error"));
    assert!(!shell.has("structure-engine-loading"));
}

// ---------------------------------------------------------------------------------------------
// Strip, density, scroll, loading
// ---------------------------------------------------------------------------------------------

/// `TSE:4290-4300`: the triggers follow `TableMetadataCaps`; PostgreSQL has Constraints, MySQL has
/// not. The DDL trigger waits for P3.5's hook (R2), so none is drawn.
#[gpui_kit::test]
fn strip_follows_the_metadata_caps(cx: &mut TestAppContext) {
    let mut mysql = open_shell(cx, "mysql", "users", FakeState::default());
    mysql.start_loaded();
    assert!(mysql.has("structure-tab-strip"));
    assert!(mysql.has("structure-tab-columns"));
    assert!(mysql.has("structure-tab-indexes"));
    assert!(mysql.has("structure-tab-foreign-keys"));
    assert!(mysql.has("structure-tab-triggers"));
    assert!(!mysql.has("structure-tab-constraints"));
    assert!(!mysql.has("structure-tab-ddl"), "no DDL hook is installed");
    let left = |shell: &mut Shell, selector: &'static str| shell.cx.debug_bounds(selector).expect(selector).left();
    let (columns, indexes, keys) = (
        left(&mut mysql, "structure-tab-columns"),
        left(&mut mysql, "structure-tab-indexes"),
        left(&mut mysql, "structure-tab-foreign-keys"),
    );
    assert!(columns < indexes && indexes < keys, "Columns, Indexes, Foreign Keys, in that order");
    drop(mysql);

    let mut pg = open_shell(cx, "postgres", "users", FakeState::default());
    pg.start_loaded();
    assert!(pg.has("structure-tab-constraints"));

    // A click on a trigger selects its tab.
    pg.click("structure-tab-indexes");
    assert_eq!(pg.read(|editor| editor.active_tab()), TableInfoTab::Indexes);
}

/// `TSE:735-744`, `:792-795`: choosing a density writes `structureEditorDensity`, sizes the control by
/// the new metrics and pushes them to both grids; the same density again does nothing; a setting
/// changed elsewhere moves the local density.
#[gpui_kit::test]
fn density_change_persists_setting_and_reloads_widths(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", "users", FakeState::default());
    shell.start_loaded();
    assert_eq!(shell.read(|editor| editor.density()), StructureDensity::Compact, "settingsStore:1071");
    assert_eq!(shell.cx.debug_bounds("structure-density").expect("density").size.height, px(24.));
    let setting = |shell: &mut Shell| {
        shell.cx.update(|_, cx| cx.global::<EditorSettingsView>().get("structureEditorDensity").cloned())
    };
    assert_eq!(setting(&mut shell), Some(json!("compact")));
    assert_eq!(shell.read(|editor| editor.density_pushes()), 0);

    // Open the listbox, choose Standard.
    shell.click("structure-density");
    assert!(shell.read(|editor| editor.density_menu_open()));
    assert!(shell.has("structure-density-menu"));
    shell.click("structure-density-standard");
    assert_eq!(shell.read(|editor| editor.density()), StructureDensity::Standard);
    assert!(!shell.read(|editor| editor.density_menu_open()), "selecting closes the menu");
    assert_eq!(setting(&mut shell), Some(json!("standard")), "persistStructureDensity");
    assert_eq!(shell.read(|editor| editor.density_pushes()), 1, "both grids took the metrics once");
    assert_eq!(shell.read(|editor| editor.density_metrics().control_height), 28.);
    assert_eq!(shell.cx.debug_bounds("structure-density").expect("density").size.height, px(28.));

    // The same density again is a no-op.
    shell.update(|editor, _, cx| editor.select_density(StructureDensity::Standard, cx));
    assert_eq!(shell.read(|editor| editor.density_pushes()), 1);

    // `watch(structureDensity)` (`TSE:816-824`): a setting written elsewhere moves the editor.
    shell.cx.update(|_, cx| {
        cx.update_global::<EditorSettingsView, _>(|view, _| {
            view.set_raw("structureEditorDensity", json!("comfortable"))
        })
    });
    shell.update(|_, _, cx| cx.notify());
    assert_eq!(shell.read(|editor| editor.density()), StructureDensity::Comfortable);
    assert_eq!(shell.read(|editor| editor.density_pushes()), 2);
}

/// `TSE:1337-1373`: leaving a tab saves its scroll position (design px) in the draft, coming back
/// restores it. The Triggers pane is the shell's own scroller; the grids' tabs use
/// `FormGrid::{scroll_offset, set_scroll_offset}` through the same hooks (Tasks 3 and 6).
#[gpui_kit::test]
fn scroll_position_restored_per_tab(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", "users", FakeState::default());
    shell.start_loaded();
    shell.update(|editor, window, cx| editor.set_active_tab(TableInfoTab::Triggers, window, cx));
    let handle = shell.update_value(|editor| editor.tab_scroll_handle(TableInfoTab::Triggers));
    let scale = shell.cx.update(|_, cx| rem_scale(cx));

    // One update, so no frame clamps the offset (the pane is empty until Task 7 fills it).
    let editor = shell.editor.clone();
    let probe = handle.clone();
    shell.cx.update(|window, cx| {
        probe.set_offset(point(px(-8. * scale), px(-120. * scale)));
        editor.update(cx, |editor, cx| editor.set_active_tab(TableInfoTab::Indexes, window, cx));
        // The offset was saved in design px when the tab was left.
        let saved = editor.read(cx).saved_scroll(TableInfoTab::Triggers).expect("a saved position");
        assert_eq!((saved.scroll_top, saved.scroll_left), (120., 8.));
        // The pane is gone with its tab: its handle starts from the top again.
        probe.set_offset(point(px(0.), px(0.)));
        editor.update(cx, |editor, cx| editor.set_active_tab(TableInfoTab::Triggers, window, cx));
        let restored = probe.offset();
        assert!((f32::from(restored.y) + 120. * scale).abs() < 0.5, "top restored: {restored:?}");
        assert!((f32::from(restored.x) + 8. * scale).abs() < 0.5, "left restored: {restored:?}");
    });

    // The draft the tab keeps carries the positions (`createCurrentDraft`).
    let draft = shell.read(|editor| editor.state().current_draft(editor.context()));
    let written = dbx_gpui::structure::persist::write_structure_draft(&draft);
    assert_eq!(written["scrollPositions"]["triggers"]["scrollTop"], json!(120));
}

/// `TSE:4281-4284`: while the structure loads the tab pane and the preview give way to the spinner;
/// the header and the Apply row stay.
#[gpui_kit::test]
fn loading_state_hides_tab_body(cx: &mut TestAppContext) {
    let fake = FakeState::default();
    fake.hang.set(true);
    let mut shell = open_shell(cx, "mysql", "users", fake);
    shell.start();
    assert!(shell.read(|editor| editor.state().loading));
    assert!(shell.has("structure-loading"));
    assert!(!shell.has("structure-tab-strip"));
    assert!(!shell.has("structure-pane"));
    assert!(shell.has("structure-target-row"), "the header stays");
    assert!(shell.has("structure-apply"), "the Apply row stays");
    // Refresh is disabled while loading.
    assert!(shell.read(|editor| editor.refresh_disabled()));
}

/// `watch(activeTab)` (`TSE:4093-4101`): a tab switch clears the column selection.
#[gpui_kit::test]
fn tab_switch_clears_column_selection(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", "users", FakeState::default());
    shell.start_loaded();
    let selection = ColumnSelection {
        active: Some("a".to_string()),
        ids: vec!["a".to_string(), "b".to_string()],
        anchor: Some("a".to_string()),
    };
    shell.update(|editor, _, _| editor.state_mut().column_selection = selection.clone());
    assert_eq!(shell.read(|editor| editor.state().column_selection.clone()), selection);

    shell.click("structure-tab-indexes");
    assert_eq!(shell.read(|editor| editor.active_tab()), TableInfoTab::Indexes);
    assert_eq!(shell.read(|editor| editor.state().column_selection.clone()), ColumnSelection::default());

    // Selecting the active tab again changes nothing.
    shell.update(|editor, _, _| editor.state_mut().column_selection = selection.clone());
    shell.click("structure-tab-indexes");
    assert_eq!(shell.read(|editor| editor.state().column_selection.clone()), selection);
}

impl Shell {
    fn update_value<R>(&mut self, f: impl FnOnce(&mut StructureEditor) -> R) -> R {
        let editor = self.editor.clone();
        self.cx.update(|_, cx| editor.update(cx, |editor, _| f(editor)))
    }
}

// ---------------------------------------------------------------------------------------------
// Keyboard (A1 #5): the shell's controls are Tab stops, as Vue's buttons and reka triggers are
// ---------------------------------------------------------------------------------------------

impl Shell {
    fn settle_preview(&mut self) {
        self.cx.executor().advance_clock(Duration::from_millis(300));
        self.cx.run_until_parked();
        self.wait(|editor| !editor.state().preview.pending && !editor.state().preview.loading);
    }

    fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.cx.run_until_parked();
    }

    /// A key as the keyboard sends it: down, then up (a focused button clicks on the key-up).
    fn press(&mut self, key: &'static str) {
        self.cx.simulate_keystrokes(key);
        self.cx.simulate_event(KeyUpEvent { keystroke: Keystroke::parse(key).expect("keystroke") });
        self.cx.run_until_parked();
    }
}

/// The selected strip trigger is the tab list's Tab stop; Tab goes on to the density listbox, whose
/// arrow keys open it; the arrow keys on the triggers move the selection (reka `TabsTrigger`,
/// automatic activation); Apply is a Tab stop that Enter presses.
#[gpui_kit::test]
fn structure_shell_tab_order_reaches_apply_and_density(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", "users", FakeState::default());
    shell.start_loaded();
    shell.cx.update(|window, _| window.activate_window());
    let column: dbx_gpui::structure::draft::ColumnDraft = serde_json::from_value(json!({
        "id": "new:price", "name": "price", "dataType": "int", "isNullable": true, "isPrimaryKey": false,
    }))
    .expect("column draft");
    shell.update(|editor, window, cx| editor.update_draft(|draft| draft.columns.push(column), window, cx));
    shell.settle_preview();
    assert!(shell.read(|editor| editor.can_apply()));

    // A press on the Columns trigger focuses it; Tab reaches the density button, not the other
    // triggers (they are `tabindex="-1"`).
    shell.click("structure-tab-columns");
    shell.keys("tab");
    shell.keys("down");
    assert!(shell.read(|editor| editor.density_menu_open()), "ArrowDown opened the focused listbox");
    shell.keys("escape");
    assert!(!shell.read(|editor| editor.density_menu_open()));

    // Back on the trigger, ArrowRight selects the next tab.
    shell.keys("shift-tab");
    shell.keys("right");
    assert_eq!(shell.read(|editor| editor.active_tab()), TableInfoTab::Indexes);
    shell.keys("left");
    assert_eq!(shell.read(|editor| editor.active_tab()), TableInfoTab::Columns);
    shell.wait(|editor| !editor.state().loading && !editor.state().secondary.any());
    shell.settle_preview();

    // With no control focused (a press on the editor's blank padding), Shift+Tab reaches the last
    // stop, Apply; Enter presses it. (GPUI routes keys with no focus at all to the window's root,
    // outside Root's Tab handling, so the press stands in for the page body.)
    let before = GUARDED.with(Cell::get);
    let editor = shell.cx.debug_bounds("structure-editor").expect("the editor is drawn");
    shell.cx.simulate_click(editor.origin + point(px(2.), px(2.)), Modifiers::none());
    shell.cx.run_until_parked();
    shell.keys("shift-tab");
    shell.press("enter");
    shell.wait(|editor| !editor.state().saving);
    assert_eq!(GUARDED.with(Cell::get), before + 1, "Enter on the focused Apply applied once");
}
