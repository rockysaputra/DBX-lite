//! P3.4 Task 7: the Foreign Keys, Constraints and Triggers tabs (`TableStructureEditor.vue`, "TSE").
//! The first test replays the UI parity fixture (`relationGates`, `scripts/gpui/structure-ui-parity.mjs`)
//! against `structure_editor::relations`; the rest drive an editor over a fake metadata backend in a
//! 1280x800 window. The fakes never touch the owner's data or the Keychain.
//!
//! Vue: `TSE:403-434` (constraints for the tab, trigger selection, rename), `:3536-3612` (the gates, add,
//! remove, drop), `:4396-4409` (the add buttons), `:4976-5139` (the three panes).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use dbx_core::schema::TablePartitionStatus;
use dbx_core::types::{ColumnInfo, ConstraintInfo, ForeignKeyInfo, IndexInfo, QueryResult, TableInfo, TriggerInfo};
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::query::guarded::Guarded;
use dbx_gpui::query::guards::{Clock, SystemClock};
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::sql::completion::parse_database_type;
use dbx_gpui::structure::apply::{ApplyExec, StructureApplyPorts};
use dbx_gpui::structure::capabilities::TableInfoTab;
use dbx_gpui::structure::draft::{constraints_for_constraints_tab, ForeignKeyDraft, StructureDraftState, TriggerDraft};
use dbx_gpui::structure::metadata::{MetadataFacet, StructureMetadataBackend, StructureTarget};
use dbx_gpui::structure_editor::relations::{
    can_edit_foreign_key_draft, can_edit_foreign_keys, can_edit_trigger_draft, can_edit_triggers, trigger_editor_kind,
    FkField, SelectKind, TriggerEditorKind, TriggerField,
};
use dbx_gpui::structure_editor::state::EditorContext;
use dbx_gpui::structure_editor::tab::InitialTabRequest;
use dbx_gpui::structure_editor::StructureEditor;
use futures::future::LocalBoxFuture;
use gpui_kit::component::input::InputState;
use gpui_kit::{
    div, px, size, AppContext as _, Context, Entity, FocusHandle, IntoElement, KeyUpEvent, Keystroke, Modifiers,
    ParentElement as _, Render, Styled as _, TestAppContext, VisualTestContext, Window,
};
use serde_json::{json, Value};

// ---------------------------------------------------------------------------------------------
// Fixture replay
// ---------------------------------------------------------------------------------------------

fn fixture() -> &'static Value {
    static FIXTURE: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    FIXTURE.get_or_init(|| serde_json::from_str(include_str!("fixtures/structure-ui-parity.json")).expect("fixture"))
}

fn arr(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or(&[])
}

fn context(db_type: &str, table: &str) -> EditorContext {
    let config: ConnectionConfig = serde_json::from_value(json!({
        "id": "c1", "name": "Main", "db_type": db_type, "host": "localhost", "port": 1,
        "username": "", "password": "",
    }))
    .expect("config");
    let target = StructureTarget::from_config(&config, "app", None, Some("public"), table);
    EditorContext::new(target, config, false)
}

/// `canEditForeignKeys`, `canEditTriggers`, the editor kinds and both draft gates, per dialect and
/// loading flag (`TSE:3536-3539`, `:3582`, `:3607`). Owner ruling Q2: SQLite and the PostgreSQL
/// family keep Vue's flags (no foreign key editing on SQLite, PostgreSQL triggers read-only).
#[test]
fn relation_gates_match_vue() {
    let cases = arr(&fixture()["relationGates"]);
    assert!(cases.len() >= 9 * 2, "every Lite dialect with and without loading");
    for case in cases {
        let label = format!("{} loading={}", case["dialect"], case["loading"]);
        let ctx = context(case["connectionDbType"].as_str().expect("connectionDbType"), "users");
        let expected = case["databaseType"].as_str().map(|name| parse_database_type(name).expect("database type"));
        assert_eq!(ctx.db(), expected, "database type of {label}");
        let loading = case["loading"].as_bool().expect("loading");

        assert_eq!(can_edit_foreign_keys(&ctx), case["canEditForeignKeys"].as_bool().unwrap(), "{label}");
        assert_eq!(can_edit_triggers(&ctx), case["canEditTriggers"].as_bool().unwrap(), "{label}");
        let kind = trigger_editor_kind(&ctx);
        assert_eq!(kind == TriggerEditorKind::Oracle, case["isOracleTriggerEditor"].as_bool().unwrap(), "{label}");
        assert_eq!(
            kind == TriggerEditorKind::SqlServer,
            case["isSqlServerTriggerEditor"].as_bool().unwrap(),
            "{label}"
        );

        let foreign_keys: Vec<ForeignKeyDraft> =
            arr(&case["foreignKeys"]).iter().map(|fk| serde_json::from_value(fk.clone()).expect("fk draft")).collect();
        let gates = arr(&case["foreignKeyGates"]);
        assert_eq!(foreign_keys.len(), gates.len(), "{label}");
        for (index, (fk, gate)) in foreign_keys.iter().zip(gates).enumerate() {
            assert_eq!(can_edit_foreign_key_draft(fk, &ctx, loading), gate.as_bool().unwrap(), "{label} fk {index}");
        }

        let triggers: Vec<TriggerDraft> = arr(&case["triggers"])
            .iter()
            .map(|trigger| serde_json::from_value(trigger.clone()).expect("trigger"))
            .collect();
        let gates = arr(&case["triggerGates"]);
        assert_eq!(triggers.len(), gates.len(), "{label}");
        for (index, (trigger, gate)) in triggers.iter().zip(gates).enumerate() {
            assert_eq!(
                can_edit_trigger_draft(trigger, &ctx, loading),
                gate.as_bool().unwrap(),
                "{label} trigger {index}"
            );
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Fakes
// ---------------------------------------------------------------------------------------------

fn ok<T: 'static>(value: T) -> LocalBoxFuture<'static, Result<T, String>> {
    Box::pin(async move { Ok(value) })
}

fn column(name: &str, primary: bool) -> ColumnInfo {
    serde_json::from_value(json!({
        "name": name, "data_type": "int", "is_nullable": !primary, "column_default": null,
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

#[derive(Default)]
struct FakeState {
    foreign_keys: RefCell<Vec<ForeignKeyInfo>>,
    constraints: RefCell<Vec<ConstraintInfo>>,
    triggers: RefCell<Vec<TriggerInfo>>,
}

struct Fake(Rc<FakeState>);

impl StructureMetadataBackend for Fake {
    fn ensure_connected(&self, _: &str) -> LocalBoxFuture<'static, Result<(), String>> {
        ok(())
    }
    fn columns(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ColumnInfo>, String>> {
        ok(vec![column("id", true), column("owner_id", false)])
    }
    fn indexes(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<IndexInfo>, String>> {
        ok(Vec::new())
    }
    fn foreign_keys(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ForeignKeyInfo>, String>> {
        ok(self.0.foreign_keys.borrow().clone())
    }
    fn constraints(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ConstraintInfo>, String>> {
        ok(self.0.constraints.borrow().clone())
    }
    fn triggers(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TriggerInfo>, String>> {
        ok(self.0.triggers.borrow().clone())
    }
    fn table_comment(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        ok(Some(String::new()))
    }
    fn list_tables(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TableInfo>, String>> {
        ok(Vec::new())
    }
    fn table_owner(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        ok(None)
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
        Box::pin(async move {
            if sql == "SHOW ENGINES" {
                return Ok(query_result(
                    json!({ "columns": ["Engine", "Support", "Comment"], "rows": [["InnoDB", "DEFAULT", ""]] }),
                ));
            }
            if sql.contains("SELECT ENGINE AS engine") {
                return Ok(query_result(json!({ "columns": ["engine"], "rows": [["InnoDB"]] })));
            }
            Err("no query".to_string())
        })
    }
}

struct FakePorts;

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
        _: Vec<String>,
        _: u64,
    ) -> LocalBoxFuture<'static, Result<Option<i64>, String>> {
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

/// A debug selector built at run time (`debug_bounds` takes a `&'static str`).
fn leak(selector: String) -> &'static str {
    Box::leak(selector.into_boxed_str())
}

struct Host {
    editor: Entity<StructureEditor>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.editor.clone())
    }
}

struct Shell {
    editor: Entity<StructureEditor>,
    cx: VisualTestContext,
}

fn foreign_key_info(name: &str) -> ForeignKeyInfo {
    serde_json::from_value(json!({
        "name": name, "column": "owner_id", "ref_schema": null, "ref_table": "owners", "ref_column": "id",
        "on_update": "CASCADE", "on_delete": "SET NULL",
    }))
    .expect("foreign key")
}

fn trigger_info(name: &str, enabled: Option<bool>) -> TriggerInfo {
    serde_json::from_value(json!({
        "name": name, "event": "INSERT", "timing": "BEFORE", "statement": format!("SELECT '{name}'"), "enabled": enabled,
    }))
    .expect("trigger")
}

fn constraint_info(name: &str, kind: &str, enabled: bool, valid: bool) -> ConstraintInfo {
    serde_json::from_value(json!({
        "name": name, "constraint_type": kind, "definition": "", "columns": ["owner_id"],
        "ref_table": if kind.starts_with('F') { json!("owners") } else { Value::Null },
        "ref_columns": ["id"], "enabled": enabled, "valid": valid,
    }))
    .expect("constraint")
}

/// An editor of `table` on a `db_type` connection, started and loaded, in a 1280x800 window.
fn open_shell(cx: &mut TestAppContext, db_type: &str, fake: FakeState) -> Shell {
    let fake = Rc::new(fake);
    let ctx = context(db_type, "users");
    cx.update(|cx| {
        if !cx.has_global::<I18n>() {
            gpui_kit::component::init(cx);
            cx.set_global(I18n::new(Locale::En));
        }
        cx.set_global(EditorSettingsView::defaults());
    });
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let backend: Rc<dyn StructureMetadataBackend> = Rc::new(Fake(fake));
    let window = cx.add_window(move |window, cx| {
        let editor = cx.new(|cx| {
            StructureEditor::new_for_test(
                "s1".into(),
                ctx,
                InitialTabRequest::default(),
                None,
                backend,
                Rc::new(|| Box::new(FakePorts) as Box<dyn StructureApplyPorts>),
                window,
                cx,
            )
        });
        *out.borrow_mut() = Some(editor.clone());
        let host = cx.new(|_| Host { editor });
        gpui_kit::component::Root::new(host, window, cx)
    });
    let editor = slot.borrow_mut().take().expect("editor");
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1280.), px(800.)));
    let mut shell = Shell { editor, cx };
    let editor = shell.editor.clone();
    shell.cx.update(|window, cx| editor.update(cx, |editor, cx| editor.ensure_started(window, cx)));
    shell.wait(|editor| !editor.state().loading && !editor.state().secondary.any());
    shell
}

impl Shell {
    fn wait(&mut self, mut done: impl FnMut(&StructureEditor) -> bool) {
        let editor = self.editor.clone();
        wait_until(&mut self.cx, |cx| cx.update(|_, cx| done(editor.read(cx))));
    }

    fn read<R>(&mut self, f: impl FnOnce(&StructureEditor) -> R) -> R {
        let editor = self.editor.clone();
        self.cx.update(|_, cx| f(editor.read(cx)))
    }

    fn update(&mut self, f: impl FnOnce(&mut StructureEditor, &mut Window, &mut Context<StructureEditor>)) {
        let editor = self.editor.clone();
        self.cx.update(|window, cx| editor.update(cx, |editor, cx| f(editor, window, cx)));
        self.cx.run_until_parked();
    }

    /// Opens a tab and waits for its metadata (`TSE:3966`).
    fn goto(&mut self, tab: TableInfoTab, facet: MetadataFacet) {
        self.update(|editor, window, cx| editor.set_active_tab(tab, window, cx));
        self.wait(move |editor| {
            !editor.state().loading && !editor.state().secondary.any() && editor.state().loaded.contains(&facet)
        });
    }

    fn has(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.cx.run_until_parked();
    }

    /// Types as a user does. `set_value` is silent, so the draft is emptied first (`clear`): the next
    /// draw syncs the input to it. Then the input is focused and typed into, key by key.
    fn type_into(&mut self, input: Entity<InputState>, clear: impl FnOnce(&mut StructureDraftState), text: &str) {
        self.update(|editor, window, cx| editor.update_draft(clear, window, cx));
        self.cx.update(|window, cx| input.update(cx, |input, cx| input.focus(window, cx)));
        self.cx.simulate_input(text);
        self.cx.run_until_parked();
    }

    fn foreign_keys(&mut self) -> Vec<ForeignKeyDraft> {
        self.read(|editor| editor.state().draft.foreign_keys.clone())
    }

    /// A key as the keyboard sends it: down, then up (a focused button clicks on the key-up).
    fn press(&mut self, key: &'static str) {
        self.cx.simulate_keystrokes(key);
        self.cx.simulate_event(KeyUpEvent { keystroke: Keystroke::parse(key).expect("keystroke") });
        self.cx.run_until_parked();
    }

    /// Focuses the Tab stop of a select trigger or row button (`slug:row id`).
    fn focus_control(&mut self, key: &str) -> FocusHandle {
        let handle =
            self.read(|editor| editor.relation_control_focus(key)).unwrap_or_else(|| panic!("{key} is no Tab stop"));
        self.cx.update(|window, cx| window.focus(&handle, cx));
        self.cx.run_until_parked();
        handle
    }

    fn focused(&mut self, handle: &FocusHandle) -> bool {
        self.cx.update(|window, _| handle.is_focused(window))
    }

    fn open(&mut self) -> Option<(SelectKind, String)> {
        self.read(|editor| editor.open_select().map(|(kind, row)| (kind, row.to_string())))
    }

    fn triggers(&mut self) -> Vec<TriggerDraft> {
        self.read(|editor| editor.state().draft.triggers.clone())
    }
}

fn mysql_with_foreign_key() -> FakeState {
    let fake = FakeState::default();
    *fake.foreign_keys.borrow_mut() = vec![foreign_key_info("fk_owner")];
    fake
}

fn mysql_with_triggers() -> FakeState {
    let fake = FakeState::default();
    *fake.triggers.borrow_mut() = vec![trigger_info("trg_a", Some(true)), trigger_info("trg_b", Some(false))];
    fake
}

// ---------------------------------------------------------------------------------------------
// Constraints (`TSE:403-407`, `:5030-5054`)
// ---------------------------------------------------------------------------------------------

/// The Constraints tab lists no foreign keys while the dedicated tab is shown: the PostgreSQL contype
/// `F` and `FOREIGN KEY` (any case, padded) both go; without the tab they stay.
#[gpui_kit::test]
fn constraints_hide_foreign_keys_when_fk_tab_exists(cx: &mut TestAppContext) {
    let all = vec![
        constraint_info("pk", "PRIMARY KEY", true, true),
        constraint_info("fk_a", " foreign key ", true, true),
        constraint_info("fk_b", "F", true, true),
        constraint_info("chk", "CHECK", false, true),
    ];
    assert_eq!(constraints_for_constraints_tab(&all, true).len(), 2);
    assert_eq!(constraints_for_constraints_tab(&all, false).len(), 4);

    let fake = FakeState::default();
    *fake.constraints.borrow_mut() = all;
    let mut shell = open_shell(cx, "postgres", fake);
    shell.goto(TableInfoTab::Constraints, MetadataFacet::Constraints);
    let listed: Vec<String> =
        shell.read(|editor| editor.constraints_for_tab().iter().map(|c| c.name.clone()).collect());
    assert_eq!(listed, ["pk", "chk"]);
    assert!(shell.has("structure-constraint-card-0") && shell.has("structure-constraint-card-1"));
    assert!(!shell.has("structure-constraint-card-2"), "the foreign keys have their own tab");
}

// ---------------------------------------------------------------------------------------------
// Foreign keys (`TSE:3541-3584`, `:4976-5028`)
// ---------------------------------------------------------------------------------------------

/// Add generates the name, appends a draft and Remove drops it again; a saved key is Dropped and
/// Restored, and a dropped key's inputs and selects are disabled (`TSE:3577-3584`).
#[gpui_kit::test]
fn foreign_key_add_remove_drop_and_restore(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", mysql_with_foreign_key());
    shell.goto(TableInfoTab::ForeignKeys, MetadataFacet::ForeignKeys);
    assert_eq!(shell.foreign_keys().len(), 1);

    shell.click("structure-add-foreign-key");
    let keys = shell.foreign_keys();
    assert_eq!(keys.len(), 2);
    assert!(keys[1].id.starts_with("new:") && keys[1].original.is_none());
    assert_eq!(keys[1].name, "fk_users_column", "`fk_<table>_column`");

    // A second new key counts up.
    shell.click("structure-add-foreign-key");
    assert_eq!(shell.foreign_keys()[2].name, "fk_users_column_2");

    // Remove (new keys): the card's own button.
    shell.click("structure-fk-remove-2");
    assert_eq!(shell.foreign_keys().len(), 2);

    // Drop and Restore (saved keys).
    let saved = keys[0].id.clone();
    assert!(shell.read(|editor| editor.can_edit_foreign_key(&saved)));
    shell.click("structure-fk-drop-0");
    assert!(shell.foreign_keys()[0].marked_for_drop);
    assert!(!shell.read(|editor| editor.can_edit_foreign_key(&saved)), "a dropped key is read-only");
    shell.click("structure-fk-drop-0");
    assert!(!shell.foreign_keys()[0].marked_for_drop, "the same button restores it");
    assert!(shell.read(|editor| editor.can_edit_foreign_key(&saved)));
}

/// Every text input writes the draft key by key; the ON DELETE / ON UPDATE selects write the action,
/// and the Default row writes the empty action (`TSE:4986-5019`).
#[gpui_kit::test]
fn foreign_key_inputs_and_action_selects_edit_the_draft(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", mysql_with_foreign_key());
    shell.goto(TableInfoTab::ForeignKeys, MetadataFacet::ForeignKeys);
    let id = shell.foreign_keys()[0].id.clone();

    for (field, text) in [
        (FkField::Name, "fk_renamed"),
        (FkField::Column, "account_id"),
        (FkField::RefTable, "accounts"),
        (FkField::RefColumn, "uid"),
        (FkField::RefSchema, "billing"),
    ] {
        let input = shell.read(|editor| editor.foreign_key_input(&id, field)).expect("the card's input");
        let row = id.clone();
        let clear = move |state: &mut StructureDraftState| {
            let fk = state.foreign_keys.iter_mut().find(|fk| fk.id == row).expect("fk");
            match field {
                FkField::Name => fk.name.clear(),
                FkField::Column => fk.column.clear(),
                FkField::RefTable => fk.ref_table.clear(),
                FkField::RefColumn => fk.ref_column.clear(),
                FkField::RefSchema => fk.ref_schema.clear(),
            }
        };
        shell.type_into(input, clear, text);
    }
    let fk = shell.foreign_keys().remove(0);
    assert_eq!(
        (fk.name.as_str(), fk.column.as_str(), fk.ref_table.as_str(), fk.ref_column.as_str(), fk.ref_schema.as_str()),
        ("fk_renamed", "account_id", "accounts", "uid", "billing")
    );

    // ON DELETE: option 1 is CASCADE, option 0 the Default row (an empty action).
    let delete_trigger = leak(format!("structure-select-fk-delete:{id}"));
    shell.click(delete_trigger);
    assert_eq!(
        shell.read(|editor| editor.open_select().map(|(kind, row)| (kind, row.to_string()))),
        Some((SelectKind::FkOnDelete, id.clone()))
    );
    shell.click("structure-select-option-1");
    assert_eq!(shell.foreign_keys()[0].on_delete, "CASCADE");
    assert!(shell.read(|editor| editor.open_select().is_none()), "choosing closes the menu");
    shell.click(delete_trigger);
    shell.click("structure-select-option-0");
    assert_eq!(shell.foreign_keys()[0].on_delete, "", "`__default` is the empty action");
    assert_eq!(shell.foreign_keys()[0].on_update, "CASCADE", "ON UPDATE is untouched");

    // ON UPDATE.
    shell.click(leak(format!("structure-select-fk-update:{id}")));
    shell.click("structure-select-option-3");
    assert_eq!(shell.foreign_keys()[0].on_update, "RESTRICT");
}

/// Review C #1: Mod+N on the Foreign Keys tab while it loads is taken (`addItemForActiveTab` returns
/// true, `TSE:3797-3799`) but adds nothing, because `addForeignKey` returns while
/// `foreignKeysLoading` (`TSE:3558`). Once loaded, Mod+N adds a key.
#[gpui_kit::test]
fn mod_n_on_loading_fk_tab_adds_nothing_but_is_taken(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", mysql_with_foreign_key());
    shell.goto(TableInfoTab::ForeignKeys, MetadataFacet::ForeignKeys);
    let before = shell.foreign_keys().len();
    shell.update(|editor, _, cx| {
        editor.state_mut().secondary.foreign_keys = true;
        cx.notify();
    });
    shell.update(|editor, window, cx| assert!(editor.add_item_for_active_tab(window, cx), "the key is taken"));
    assert_eq!(shell.foreign_keys().len(), before, "no key is added while the facet loads");

    shell.update(|editor, _, cx| {
        editor.state_mut().secondary.foreign_keys = false;
        cx.notify();
    });
    shell.update(|editor, window, cx| assert!(editor.add_item_for_active_tab(window, cx)));
    assert_eq!(shell.foreign_keys().len(), before + 1);
}

/// Ledger (e): the ON DELETE select is a Tab stop with reka `Select`'s keys. Enter opens it on the
/// selected option; the arrows, Home and End move without wrapping; Enter chooses and closes, the focus
/// staying on the trigger; typing in the open list jumps to the next match; a closed trigger's
/// typeahead changes the value without opening; Escape closes without a change.
#[gpui_kit::test]
fn fk_action_select_keyboard_follows_reka(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", mysql_with_foreign_key());
    shell.goto(TableInfoTab::ForeignKeys, MetadataFacet::ForeignKeys);
    shell.cx.update(|window, _| window.activate_window());
    let id = shell.foreign_keys()[0].id.clone();
    assert_eq!(shell.foreign_keys()[0].on_delete, "SET NULL");
    // Rows: Default, CASCADE, SET NULL, RESTRICT, NO ACTION.
    let trigger = shell.focus_control(&format!("fk-delete:{id}"));

    shell.press("enter");
    assert_eq!(shell.open(), Some((SelectKind::FkOnDelete, id.clone())));
    let highlight = |shell: &mut Shell| shell.read(|editor| editor.open_select_highlight());
    assert_eq!(highlight(&mut shell), Some(2), "the selected option is highlighted");
    for (key, want) in [("down", 3), ("down", 4), ("down", 4), ("home", 0), ("end", 4), ("up", 3)] {
        shell.press(key);
        assert_eq!(highlight(&mut shell), Some(want), "after {key}");
    }
    shell.press("enter");
    assert_eq!(shell.foreign_keys()[0].on_delete, "RESTRICT");
    assert_eq!(shell.open(), None, "choosing closes the menu");
    assert!(shell.focused(&trigger), "the trigger keeps the focus");

    // Typeahead in the open list: `c` from RESTRICT wraps to CASCADE.
    shell.press("down");
    assert_eq!(highlight(&mut shell), Some(3));
    shell.press("c");
    assert_eq!(highlight(&mut shell), Some(1));
    shell.press("enter");
    assert_eq!(shell.foreign_keys()[0].on_delete, "CASCADE");

    // Typeahead on the closed trigger, once the last search has expired.
    std::thread::sleep(Duration::from_millis(1_100));
    shell.press("n");
    assert_eq!(shell.foreign_keys()[0].on_delete, "NO ACTION");
    assert_eq!(shell.open(), None, "the menu stays closed");

    shell.press("down");
    assert!(shell.open().is_some());
    shell.press("escape");
    assert_eq!(shell.open(), None);
    assert_eq!(shell.foreign_keys()[0].on_delete, "NO ACTION", "Escape changes nothing");
    assert_eq!(shell.foreign_keys()[0].on_update, "CASCADE", "ON UPDATE is untouched");
}

/// A dropped key's selects are disabled, so they are no Tab stops; its Restore button stays one and
/// Enter on it restores the key (`TSE:4997-5004`).
#[gpui_kit::test]
fn dropped_fk_selects_leave_the_tab_order(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", mysql_with_foreign_key());
    shell.goto(TableInfoTab::ForeignKeys, MetadataFacet::ForeignKeys);
    shell.cx.update(|window, _| window.activate_window());
    let id = shell.foreign_keys()[0].id.clone();
    // Enabled, the select follows the button in the Tab order (DOM order: the first row's inputs and
    // button, then the second row's selects).
    let action = shell.focus_control(&format!("fk-action:{id}"));
    let delete = shell.read(|editor| editor.relation_control_focus(&format!("fk-delete:{id}"))).expect("select");
    shell.press("tab");
    assert!(shell.focused(&delete), "Tab goes from Drop to ON DELETE");

    // Dropped: Tab from the button skips both selects.
    shell.focus_control(&format!("fk-action:{id}"));
    shell.press("enter");
    assert!(shell.foreign_keys()[0].marked_for_drop, "Enter on the focused Drop button drops");
    assert!(shell.focused(&action));
    shell.press("tab");
    assert!(!shell.focused(&delete), "a disabled select is no Tab stop");
    let update = shell.read(|editor| editor.relation_control_focus(&format!("fk-update:{id}"))).expect("select");
    assert!(!shell.focused(&update));
    assert_eq!(shell.open(), None);

    shell.focus_control(&format!("fk-action:{id}"));
    shell.press("enter");
    assert!(!shell.foreign_keys()[0].marked_for_drop, "Enter on the focused Restore button restores");
}
#[gpui_kit::test]
fn add_foreign_key_is_disabled_without_the_capability(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "sqlserver", FakeState::default());
    shell.goto(TableInfoTab::ForeignKeys, MetadataFacet::ForeignKeys);
    assert!(shell.has("structure-add-foreign-key"), "the button is drawn, disabled");
    shell.click("structure-add-foreign-key");
    assert!(shell.foreign_keys().is_empty());
}

// ---------------------------------------------------------------------------------------------
// Triggers (`TSE:3586-3612`, `:5056-5139`)
// ---------------------------------------------------------------------------------------------

/// The pencil flips the name into an input, typing writes the draft, Enter and the Check button end
/// the rename (`TSE:5070-5086`).
#[gpui_kit::test]
fn trigger_rename_in_place_commits_on_enter(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", mysql_with_triggers());
    shell.goto(TableInfoTab::Triggers, MetadataFacet::Triggers);
    let first = shell.triggers()[0].id.clone();
    assert_eq!(shell.read(|editor| editor.selected_trigger_id().map(str::to_string)), Some(first.clone()));
    assert!(!shell.has("structure-trigger-rename-0"), "the name is a label until the pencil is pressed");

    shell.click("structure-trigger-rename-button-0");
    assert_eq!(shell.read(|editor| editor.renaming_trigger_id().map(str::to_string)), Some(first.clone()));
    assert!(shell.has("structure-trigger-rename-0"));
    let input = shell.read(|editor| editor.trigger_input(&first, TriggerField::Name)).expect("rename input");
    shell.type_into(input, |state| state.triggers[0].name.clear(), "trg_renamed");
    assert_eq!(shell.triggers()[0].name, "trg_renamed", "the draft follows every keystroke");

    shell.cx.simulate_keystrokes("enter");
    shell.cx.run_until_parked();
    assert_eq!(shell.read(|editor| editor.renaming_trigger_id().map(str::to_string)), None, "Enter ends the rename");
    assert_eq!(shell.triggers()[0].name, "trg_renamed", "and keeps the name");
    assert!(!shell.has("structure-trigger-rename-0"));

    // The Check button ends it too.
    shell.click("structure-trigger-rename-button-0");
    assert!(shell.read(|editor| editor.renaming_trigger_id().is_some()));
    shell.click("structure-trigger-rename-done-0");
    assert!(shell.read(|editor| editor.renaming_trigger_id().is_none()));
}

/// Clicking a row selects it and the statement editor below follows; typing writes that trigger's
/// statement only (`TSE:5126-5138`).
#[gpui_kit::test]
fn selected_trigger_statement_edits_draft(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", mysql_with_triggers());
    shell.goto(TableInfoTab::Triggers, MetadataFacet::Triggers);
    let triggers = shell.triggers();
    let (first, second) = (triggers[0].id.clone(), triggers[1].id.clone());
    assert_eq!(
        shell.read(|editor| editor.selected_trigger_id().map(str::to_string)),
        Some(first.clone()),
        "the first is selected"
    );

    shell.click("structure-trigger-row-1");
    assert_eq!(shell.read(|editor| editor.selected_trigger_id().map(str::to_string)), Some(second.clone()));
    let area = shell.read(|editor| editor.trigger_statement_input(&second)).expect("statement editor");
    shell.update(|editor, window, cx| editor.update_draft(|state| state.triggers[1].statement.clear(), window, cx));
    shell.cx.update(|window, cx| area.update(cx, |area, cx| area.focus(window, cx)));
    shell.cx.simulate_input("BEGIN SELECT 1; END");
    shell.cx.run_until_parked();
    let triggers = shell.triggers();
    assert_eq!(triggers[1].statement, "BEGIN SELECT 1; END");
    assert_eq!(triggers[0].statement, "SELECT 'trg_a'", "the other trigger is untouched");
}

/// Add appends a dialect-default trigger and selects it, Remove drops it and the selection falls to
/// the first trigger (`TSE:3586-3603`, `:413-424`).
#[gpui_kit::test]
fn new_trigger_is_selected_and_removed_by_its_button(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", mysql_with_triggers());
    shell.goto(TableInfoTab::Triggers, MetadataFacet::Triggers);
    let first = shell.triggers()[0].id.clone();
    shell.click("structure-add-trigger");
    let triggers = shell.triggers();
    assert_eq!(triggers.len(), 3);
    let added = &triggers[2];
    assert!(added.id.starts_with("new:") && added.original.is_none());
    assert_eq!(
        (added.timing.as_str(), added.event.as_str(), added.statement.as_str()),
        ("BEFORE", "INSERT", "BEGIN\n  \nEND")
    );
    assert_eq!(shell.read(|editor| editor.selected_trigger_id().map(str::to_string)), Some(added.id.clone()));

    shell.click("structure-trigger-action-2");
    assert_eq!(shell.triggers().len(), 2);
    assert_eq!(
        shell.read(|editor| editor.selected_trigger_id().map(str::to_string)),
        Some(first),
        "the selection falls to the first"
    );

    // Drop and Restore of a saved trigger.
    shell.click("structure-trigger-action-0");
    assert!(shell.triggers()[0].marked_for_drop);
    let id = shell.triggers()[0].id.clone();
    assert!(!shell.read(|editor| editor.can_edit_trigger(&id)));
    shell.click("structure-trigger-action-0");
    assert!(!shell.triggers()[0].marked_for_drop);
}

/// The timing and event controls follow the dialect (`TSE:5088-5109`, `:3607`). MySQL: two selects,
/// the timing options BEFORE and AFTER, and a choice writes the draft.
#[gpui_kit::test]
fn mysql_trigger_timing_and_event_are_selects(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", mysql_with_triggers());
    shell.goto(TableInfoTab::Triggers, MetadataFacet::Triggers);
    let id = shell.triggers()[0].id.clone();
    let timing = leak(format!("structure-select-trigger-timing:{id}"));
    let event = leak(format!("structure-select-trigger-event:{id}"));
    assert!(shell.has(timing) && shell.has(event));
    shell.click(timing);
    shell.click("structure-select-option-1");
    assert_eq!(shell.triggers()[0].timing, "AFTER");
    shell.click(event);
    shell.click("structure-select-option-2");
    assert_eq!(shell.triggers()[0].event, "DELETE");
}

/// SQL Server: the timing select offers AFTER and INSTEAD OF, the event is text.
#[gpui_kit::test]
fn sqlserver_trigger_timing_is_a_select_and_event_is_text(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "sqlserver", FakeState::default());
    shell.goto(TableInfoTab::Triggers, MetadataFacet::Triggers);
    shell.click("structure-add-trigger");
    let id = shell.triggers()[0].id.clone();
    assert_eq!(shell.triggers()[0].timing, "AFTER");
    assert!(shell.has(leak(format!("structure-select-trigger-timing:{id}"))));
    assert!(!shell.has(leak(format!("structure-select-trigger-event:{id}"))), "the event is a text input");
    assert!(shell.has("structure-trigger-event-0"));
    shell.click(leak(format!("structure-select-trigger-timing:{id}")));
    shell.click("structure-select-option-1");
    assert_eq!(shell.triggers()[0].timing, "INSTEAD OF");
}

/// Oracle: text inputs for both; saved triggers cannot be edited.
#[gpui_kit::test]
fn oracle_trigger_timing_and_event_are_text(cx: &mut TestAppContext) {
    let fake = FakeState::default();
    *fake.triggers.borrow_mut() = vec![trigger_info("TRG_A", None)];
    let mut shell = open_shell(cx, "oracle", fake);
    shell.goto(TableInfoTab::Triggers, MetadataFacet::Triggers);
    let saved = shell.triggers()[0].id.clone();
    assert!(!shell.read(|editor| editor.can_edit_trigger(&saved)), "a saved Oracle trigger is read-only");
    shell.click("structure-add-trigger");
    let added = shell.triggers()[1].id.clone();
    assert_eq!(shell.triggers()[1].timing, "BEFORE EACH ROW");
    assert_eq!(shell.triggers()[1].statement, "BEGIN\n  NULL;\nEND");
    assert!(shell.read(|editor| editor.can_edit_trigger(&added)));
    assert!(!shell.has(leak(format!("structure-select-trigger-timing:{added}"))), "Oracle timing is text");
    assert!(!shell.has(leak(format!("structure-select-trigger-event:{added}"))), "Oracle event is text");
}

/// Review C #3: the Oracle timing and event text inputs stop the press (`@click.stop`, `TSE:5096`,
/// `:5105`), so clicking into another trigger's input keeps the selected trigger.
#[gpui_kit::test]
fn oracle_timing_input_click_keeps_selection(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "oracle", FakeState::default());
    shell.goto(TableInfoTab::Triggers, MetadataFacet::Triggers);
    shell.click("structure-add-trigger");
    shell.click("structure-add-trigger");
    let first = shell.triggers()[0].id.clone();
    shell.update(|editor, _, cx| editor.select_trigger(&first, cx));
    assert_eq!(shell.read(|editor| editor.selected_trigger_id().map(str::to_string)), Some(first.clone()));

    shell.click("structure-trigger-timing-1");
    assert_eq!(shell.read(|editor| editor.selected_trigger_id().map(str::to_string)), Some(first.clone()));
    shell.click("structure-trigger-event-1");
    assert_eq!(shell.read(|editor| editor.selected_trigger_id().map(str::to_string)), Some(first));
}

/// Ledger (e) on a trigger row: the timing and event selects and the row buttons are Tab stops in DOM
/// order; Tab out of an open select closes it; Space on the focused pencil starts the rename; Enter on
/// the focused Remove button removes a new trigger.
#[gpui_kit::test]
fn trigger_row_controls_take_the_keyboard(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", mysql_with_triggers());
    shell.goto(TableInfoTab::Triggers, MetadataFacet::Triggers);
    shell.cx.update(|window, _| window.activate_window());
    let id = shell.triggers()[0].id.clone();

    let timing = shell.focus_control(&format!("trigger-timing:{id}"));
    shell.press("enter");
    assert_eq!(shell.open(), Some((SelectKind::TriggerTiming, id.clone())));
    shell.press("tab");
    let event = shell.read(|editor| editor.relation_control_focus(&format!("trigger-event:{id}"))).expect("select");
    assert!(shell.focused(&event), "Tab moves from timing to event");
    assert!(!shell.focused(&timing));
    assert_eq!(shell.open(), None, "the open select closes as the focus leaves it");

    // Event: ArrowDown opens on INSERT, End and Enter choose DELETE.
    shell.press("down");
    shell.press("end");
    shell.press("enter");
    assert_eq!(shell.triggers()[0].event, "DELETE");

    shell.focus_control(&format!("trigger-rename:{id}"));
    shell.press("space");
    assert_eq!(shell.read(|editor| editor.renaming_trigger_id().map(str::to_string)), Some(id.clone()));
    shell.update(|editor, _, cx| editor.finish_rename_trigger(cx));

    shell.click("structure-add-trigger");
    let added = shell.triggers()[2].id.clone();
    shell.focus_control(&format!("trigger-action:{added}"));
    shell.press("enter");
    assert_eq!(shell.triggers().len(), 2, "Enter on the focused Remove button removes the new trigger");
}

/// PostgreSQL triggers stay read-only (owner ruling Q2): Add is disabled and no row is editable.
#[gpui_kit::test]
fn postgres_triggers_are_read_only(cx: &mut TestAppContext) {
    let fake = FakeState::default();
    *fake.triggers.borrow_mut() = vec![trigger_info("trg_a", Some(true))];
    let mut shell = open_shell(cx, "postgres", fake);
    shell.goto(TableInfoTab::Triggers, MetadataFacet::Triggers);
    let id = shell.triggers()[0].id.clone();
    assert!(!shell.read(|editor| editor.can_edit_trigger(&id)));
    shell.click("structure-add-trigger");
    assert_eq!(shell.triggers().len(), 1);
    // The pencil is disabled: a click does not start a rename.
    shell.click("structure-trigger-rename-button-0");
    assert!(shell.read(|editor| editor.renaming_trigger_id().is_none()));
}

// ---------------------------------------------------------------------------------------------
// Empty, error and loading states (`TSE:4979-4986`, `:5032-5039`, `:5058-5065`)
// ---------------------------------------------------------------------------------------------

/// A tab without records says so (`structureEditor.emptyReadonly`).
#[gpui_kit::test]
fn empty_tabs_show_empty_readonly(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", FakeState::default());
    shell.goto(TableInfoTab::ForeignKeys, MetadataFacet::ForeignKeys);
    assert!(shell.has("structure-relations-empty"));
    shell.goto(TableInfoTab::Triggers, MetadataFacet::Triggers);
    assert!(shell.has("structure-relations-empty"));
}

/// The Constraints tab of an empty table says so too.
#[gpui_kit::test]
fn empty_constraints_tab_shows_empty_readonly(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "postgres", FakeState::default());
    shell.goto(TableInfoTab::Constraints, MetadataFacet::Constraints);
    assert!(shell.has("structure-relations-empty"));
}

/// A failed facet shows its message in the destructive block instead of the cards.
#[gpui_kit::test]
fn facet_error_shows_destructive_block(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "postgres", mysql_with_foreign_key());
    shell.goto(TableInfoTab::ForeignKeys, MetadataFacet::ForeignKeys);
    assert!(!shell.has("structure-relations-error") && shell.has("structure-fk-card-0"));
    shell.update(|editor, _, cx| {
        editor.state_mut().secondary_errors.insert(MetadataFacet::ForeignKeys, "permission denied".to_string());
        cx.notify();
    });
    assert!(shell.has("structure-relations-error"));
    assert!(!shell.has("structure-fk-card-0"), "the cards are replaced");

    for (tab, facet) in
        [(TableInfoTab::Constraints, MetadataFacet::Constraints), (TableInfoTab::Triggers, MetadataFacet::Triggers)]
    {
        shell.goto(tab, facet);
        shell.update(move |editor, _, cx| {
            editor.state_mut().secondary_errors.insert(facet, "permission denied".to_string());
            cx.notify();
        });
        assert!(shell.has("structure-relations-error"), "{tab:?}");
    }
}

/// The add buttons are disabled while their facet loads, and the pane shows the spinner
/// (`:disabled="!canEditForeignKeys || foreignKeysLoading"`, `TSE:4402`, `:4406`).
#[gpui_kit::test]
fn add_buttons_disabled_while_loading(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", mysql_with_triggers());
    shell.goto(TableInfoTab::ForeignKeys, MetadataFacet::ForeignKeys);
    shell.update(|editor, _, cx| {
        editor.state_mut().secondary.foreign_keys = true;
        cx.notify();
    });
    assert!(shell.has("structure-relations-loading"));
    shell.click("structure-add-foreign-key");
    assert!(shell.foreign_keys().is_empty(), "no key was added while loading");
    shell.update(|editor, _, cx| {
        editor.state_mut().secondary.foreign_keys = false;
        cx.notify();
    });
    shell.click("structure-add-foreign-key");
    assert_eq!(shell.foreign_keys().len(), 1, "enabled again");

    shell.goto(TableInfoTab::Triggers, MetadataFacet::Triggers);
    shell.update(|editor, _, cx| {
        editor.state_mut().secondary.triggers = true;
        cx.notify();
    });
    assert!(shell.has("structure-relations-loading"));
    shell.click("structure-add-trigger");
    assert_eq!(shell.triggers().len(), 2, "no trigger was added while loading");
    shell.update(|editor, _, cx| {
        editor.state_mut().secondary.triggers = false;
        cx.notify();
    });
    shell.click("structure-add-trigger");
    assert_eq!(shell.triggers().len(), 3);
}
