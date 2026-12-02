//! P3.4 Task 4: the column operations of the structure editor (`TableStructureEditor.vue`, "TSE"):
//! add, copy, drop / restore / remove, reorder and the local column order, the search, the context
//! menu, `addItemForActiveTab` and the focused-column keys.
//!
//! The first part replays the UI parity fixture (`rowOps`) and the pure helpers; the second drives
//! an editor over a fake metadata backend; the third drives a real workspace, so the keys go through
//! the R4 keystroke interceptor with the focus inside a grid input. Temp data dirs only; never the
//! owner's data or the Keychain.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use dbx_core::schema::TablePartitionStatus;
use dbx_core::types::{ColumnInfo, ConstraintInfo, ForeignKeyInfo, IndexInfo, QueryResult, TableInfo, TriggerInfo};
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::grid::layout_store::{
    cached_table_column_order, parse_table_column_order, table_column_order_json, table_column_order_scope_key,
    TABLE_ORDER_PREFIX,
};
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::query::guarded::Guarded;
use dbx_gpui::query::guards::{Clock, SystemClock};
use dbx_gpui::services::{self, Services};
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::settings::SettingsStore;
use dbx_gpui::sql::completion::parse_database_type;
use dbx_gpui::structure::apply::{ApplyExec, StructureApplyPorts};
use dbx_gpui::structure::capabilities::TableInfoTab;
use dbx_gpui::structure::data_types::default_new_column_data_type;
use dbx_gpui::structure::draft::ColumnDraft;
use dbx_gpui::structure::metadata::{StructureMetadataBackend, StructureTarget};
use dbx_gpui::structure_editor::column_menu::{column_context_menu, ColumnMenuAction};
use dbx_gpui::structure_editor::column_ops::{
    add_column, add_item_for_tab, column_search_matches, copy_column, copy_column_rows, drop_or_remove_columns,
    new_column, next_search_match, AddItem, ADD_COLUMN_SHORTCUT_HINT, COPY_COLUMN_SHORTCUT_HINT,
    DROP_COLUMN_SHORTCUT_HINT, LOCAL_COLUMN_ORDER_NOTICE,
};
use dbx_gpui::structure_editor::column_rules::{visible_column_fields, ColumnField};
use dbx_gpui::structure_editor::state::{ColumnSelection, EditorContext, EditorState};
use dbx_gpui::structure_editor::surface::StructureTestBackend;
use dbx_gpui::structure_editor::tab::{InitialTabRequest, StructureTabRequest};
use dbx_gpui::structure_editor::StructureEditor;
use dbx_gpui::widgets::form_grid::{CellRef, RowSelection};
use dbx_gpui::workspace::title_bar::Toast;
use dbx_gpui::workspace::Workspace;
use futures::future::LocalBoxFuture;
use gpui_kit::{
    px, size, AppContext as _, Entity, Focusable as _, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent,
    TestAppContext, VisualTestContext,
};
use serde_json::{json, Value};

// ---------------------------------------------------------------------------------------------
// The fixture and the pure helpers
// ---------------------------------------------------------------------------------------------

fn fixture() -> &'static Value {
    static FIXTURE: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    FIXTURE
        .get_or_init(|| serde_json::from_str(include_str!("fixtures/structure-ui-parity.json")).expect("valid fixture"))
}

fn arr(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or(&[])
}

fn config_of(db_type: &str, profile: Option<&str>) -> ConnectionConfig {
    let mut config = json!({
        "id": "c1", "name": "Main", "db_type": db_type, "host": "localhost", "port": 1,
        "username": "", "password": "",
    });
    if let Some(profile) = profile {
        config["driver_profile"] = json!(profile);
    }
    serde_json::from_value(config).expect("config")
}

/// An editor context of a fixture dialect (schema `public`, table `users`; "" is create mode).
fn context(db_type: &str, profile: Option<&str>, table: &str) -> EditorContext {
    let config = config_of(db_type, profile);
    let target = StructureTarget::from_config(&config, "app", None, Some("public"), table);
    EditorContext::new(target, config, false)
}

fn case_context(case: &Value) -> EditorContext {
    let create_mode = case["createMode"].as_bool().unwrap_or(false);
    let ctx = context(
        case["connectionDbType"].as_str().expect("connectionDbType"),
        case.get("driverProfile").and_then(Value::as_str),
        if create_mode { "" } else { "users" },
    );
    let expected = case["databaseType"].as_str().map(|name| parse_database_type(name).expect("database type"));
    assert_eq!(ctx.db(), expected, "database type of {}", case["dialect"]);
    ctx
}

fn drafts(value: &Value) -> Vec<ColumnDraft> {
    arr(value).iter().map(|draft| serde_json::from_value(draft.clone()).expect("column draft")).collect()
}

fn ids(columns: &[ColumnDraft]) -> Vec<&str> {
    columns.iter().map(|column| column.id.as_str()).collect()
}

fn draft(id: &str, existing: bool) -> ColumnDraft {
    let mut value = json!({
        "id": id, "name": id, "dataType": "int", "isNullable": true, "defaultValue": "", "comment": "",
        "isPrimaryKey": false, "extra": {}, "markedForDrop": false,
    });
    if existing {
        value["original"] = json!({
            "name": id, "data_type": "int", "is_nullable": true, "column_default": null, "is_primary_key": false,
            "extra": null, "comment": null,
        });
    }
    serde_json::from_value(value).expect("draft")
}

/// A counter for `create_id`: `"1"`, `"2"`, ...
fn counter() -> impl FnMut() -> String {
    let mut next = 0;
    move || {
        next += 1;
        next.to_string()
    }
}

/// `addColumn(afterColumn)` (`TSE:2599-2601`): right below the focused column; without one, after
/// the selected row (`resolveInsertColumnIndex`), else at the end.
#[test]
fn add_column_inserts_after_focused_or_selection() {
    let base = vec![draft("a", true), draft("b", true), draft("c", true)];
    let mut ids_of = counter();
    let mut columns = base.clone();
    let id = add_column(&mut columns, Some("a"), Some("c"), new_column(None, &[], &mut ids_of));
    assert_eq!(ids(&columns), ["a", id.as_str(), "b", "c"], "after the focused row wins over the selection");

    let mut columns = base.clone();
    let id = add_column(&mut columns, None, Some("b"), new_column(None, &[], &mut ids_of));
    assert_eq!(ids(&columns), ["a", "b", id.as_str(), "c"], "after the selected row");

    let mut columns = base.clone();
    let id = add_column(&mut columns, None, None, new_column(None, &[], &mut ids_of));
    assert_eq!(ids(&columns), ["a", "b", "c", id.as_str()], "appended without a selection");

    // A dropped selected row is no insertion anchor; a missing `after` falls back to the selection.
    let mut columns = base.clone();
    columns[1].marked_for_drop = true;
    let id = add_column(&mut columns, Some("gone"), Some("b"), new_column(None, &[], &mut ids_of));
    assert_eq!(ids(&columns), ["a", "b", "c", id.as_str()]);
}

/// `TSE:2584-2598`: `new:{uuid}`, empty name, the dialect's default type, nullable, empty extras.
#[test]
fn new_column_uses_default_type_and_new_prefix() {
    for db in [Some(DatabaseType::Mysql), Some(DatabaseType::Postgres), Some(DatabaseType::Sqlite), None] {
        let options = vec!["varchar".to_string(), "int".to_string()];
        let column = new_column(db, &options, &mut || "u1".to_string());
        assert_eq!(column.id, "new:u1");
        assert_eq!(column.name, "");
        assert_eq!(column.data_type, default_new_column_data_type(db, &options), "{db:?}");
        assert!(column.is_nullable && !column.is_primary_key && !column.marked_for_drop);
        assert!(column.original.is_none() && column.original_position.is_none());
        assert_eq!(column.enum_values, Some(Vec::new()));
        assert_eq!((column.character_set.as_deref(), column.collation.as_deref()), (Some(""), Some("")));
        assert_eq!((column.default_value.as_str(), column.comment.as_str()), ("", ""));
    }
}

/// `copyColumn` and `copyColumnRows` (`TSE:2570-2576`, `:3215-3227`): each copy lands right below
/// its own source, the copies keep their relative order and dropped sources are skipped.
#[test]
fn copy_rows_insert_each_copy_below_its_source() {
    let mut ids_of = counter();
    let mut columns = vec![draft("a", true), draft("b", true), draft("c", true), draft("d", true)];
    columns[2].marked_for_drop = true;
    let sources: Vec<String> = ["a", "c", "d"].map(String::from).into();
    let copied = copy_column_rows(&mut columns, &sources, &mut ids_of);
    assert_eq!(copied.len(), 2, "the dropped source has no copy");
    assert_eq!(ids(&columns), ["a", copied[0].as_str(), "b", "c", "d", copied[1].as_str()]);
    let copy = &columns[1];
    assert!(copy.id.starts_with("new:") && copy.original.is_none() && !copy.is_primary_key);
    assert_eq!(copy.name, "a");

    // The single copy goes below its source; a dropped source has none.
    let mut columns = vec![draft("a", true), draft("b", true)];
    let id = copy_column(&mut columns, "a", &mut ids_of).expect("a copy");
    assert_eq!(ids(&columns), ["a", id.as_str(), "b"]);
    columns[2].marked_for_drop = true;
    assert_eq!(copy_column(&mut columns, "b", &mut ids_of), None);
}

/// `dropOrRemoveColumns` (`TSE:3236-3244`): existing columns are marked (a dropped one stays
/// dropped), new ones are removed, and neither stays selected.
#[test]
fn drop_or_remove_marks_existing_and_removes_new() {
    let ctx = context("mysql", Some("mysql"), "users");
    let mut columns = vec![draft("a", true), draft("b", true), draft("new:x", false)];
    columns[1].marked_for_drop = true;
    let mut sel = ColumnSelection {
        ids: vec!["a".into(), "new:x".into()],
        active: Some("new:x".into()),
        anchor: Some("a".into()),
    };
    let targets: Vec<String> = ["a", "b", "new:x"].map(String::from).into();
    drop_or_remove_columns(&mut columns, &targets, &mut sel, &ctx);
    assert_eq!(ids(&columns), ["a", "b"]);
    assert!(columns[0].marked_for_drop, "an existing column is marked");
    assert!(columns[1].marked_for_drop, "a dropped column is not restored");
    assert_eq!(sel, ColumnSelection::default(), "dropped and removed rows leave the selection");
}

fn tab_of(name: &str) -> TableInfoTab {
    match name {
        "columns" => TableInfoTab::Columns,
        "indexes" => TableInfoTab::Indexes,
        "foreignKeys" => TableInfoTab::ForeignKeys,
        "constraints" => TableInfoTab::Constraints,
        "triggers" => TableInfoTab::Triggers,
        "ddl" => TableInfoTab::Ddl,
        other => panic!("unknown tab {other}"),
    }
}

/// The `rowOps` menus (`columnContextMenuItems`, `TSE:3251-3274`): single and batch labels (the
/// fixture writes `key#count`), Restore on a dropped row, disabled when not every target drops.
#[test]
fn context_menu_matches_vue() {
    let mut checked = 0;
    // B5: the fixture's rows include a dropped one, so Restore is replayed too.
    let restores = arr(&fixture()["rowOps"])
        .iter()
        .filter_map(|case| case.get("menus"))
        .flat_map(|menus| arr(menus).iter())
        .flat_map(|menu| arr(&menu["items"]).iter())
        .filter(|item| item["label"] == "structureEditor.restore")
        .count();
    assert!(restores > 0, "the fixture has a Restore entry");
    for case in arr(&fixture()["rowOps"]) {
        let Some(menus) = case.get("menus") else { continue };
        let ctx = case_context(case);
        let create_mode = case["createMode"].as_bool().unwrap();
        let columns = drafts(&case["columns"]);
        for menu in arr(menus) {
            let id = menu["column"].as_str().unwrap();
            let column = columns.iter().find(|column| column.id == id).expect("menu column");
            let sel = ColumnSelection {
                ids: arr(&menu["selected"]).iter().map(|id| id.as_str().unwrap().to_string()).collect(),
                ..ColumnSelection::default()
            };
            let got: Vec<Value> = column_context_menu(column, &sel, &columns, &ctx, create_mode)
                .iter()
                .map(|entry| {
                    let label = match entry.count {
                        Some(count) => format!("{}#{count}", entry.label_key),
                        None => entry.label_key.to_string(),
                    };
                    json!({
                        "label": label,
                        "icon": format!("{:?}", entry.icon),
                        "variant": if entry.destructive { json!("destructive") } else { Value::Null },
                        "disabled": entry.disabled,
                    })
                })
                .collect();
            assert_eq!(
                Value::Array(got),
                menu["items"],
                "{} create={create_mode} {id} {}",
                case["dialect"],
                menu["selected"]
            );
            checked += 1;
        }
    }
    assert!(checked > 100, "every dialect's menus ({checked})");

    // The actions carry the targets in row order (`selectedColumnsInOrder`).
    let ctx = context("mysql", Some("mysql"), "users");
    let columns = vec![draft("a", true), draft("b", true), draft("new:c", false)];
    let sel = ColumnSelection { ids: vec!["new:c".into(), "a".into()], ..ColumnSelection::default() };
    let menu = column_context_menu(&columns[2], &sel, &columns, &ctx, false);
    assert_eq!(menu[0].action, ColumnMenuAction::Copy(vec!["a".into(), "new:c".into()]));
    assert_eq!(menu[1].action, ColumnMenuAction::DropOrRemove(vec!["a".into(), "new:c".into()]));
    // Not part of the selection: the row alone, "remove" for a new row.
    let menu = column_context_menu(&columns[1], &sel, &columns, &ctx, false);
    assert_eq!((menu[1].label_key, menu[1].count), ("structureEditor.drop", None));
    let lone = ColumnSelection::default();
    assert_eq!(column_context_menu(&columns[2], &lone, &columns, &ctx, false)[1].label_key, "structureEditor.remove");
}

/// The `rowOps` `addItem` cases (`addItemForActiveTab`, `TSE:3788-3806`), per dialect, mode, tab and
/// trigger loading.
#[test]
fn add_item_for_tab_matches_vue() {
    let mut checked = 0;
    for case in arr(&fixture()["rowOps"]) {
        let Some(add) = case.get("addItem") else { continue };
        let ctx = case_context(case);
        let create_mode = case["createMode"].as_bool().unwrap();
        let mut state = EditorState::new(create_mode);
        state.secondary.triggers = add["triggersLoading"].as_bool().unwrap();
        let got = add_item_for_tab(tab_of(add["tab"].as_str().unwrap()), &state, &ctx, create_mode);
        let want = match arr(&add["called"]).first().and_then(Value::as_str) {
            Some("addColumn") => Some(AddItem::Column),
            Some("addIndex") => Some(AddItem::Index),
            Some("addForeignKey") => Some(AddItem::ForeignKey),
            Some("addTrigger") => Some(AddItem::Trigger),
            None => None,
            Some(other) => panic!("unknown add {other}"),
        };
        assert_eq!(got, want, "{} create={create_mode} {}", case["dialect"], add);
        assert_eq!(got.is_some(), add["result"].as_bool().unwrap());
        checked += 1;
    }
    assert!(checked > 100, "every dialect's tabs ({checked})");
}

/// `{ version: 1, order }` (`CLS:132-150`); a wrong version, a non-array order or a non-object reads
/// as no order; non-string entries are dropped. The scope key falls back to the database.
#[test]
fn table_column_order_round_trips_vue_payload() {
    let order: Vec<String> = ["id\u{0}0", "name\u{0}0"].map(String::from).into();
    let payload = table_column_order_json(&order);
    assert_eq!(payload, json!({ "version": 1, "order": ["id\u{0}0", "name\u{0}0"] }));
    assert_eq!(parse_table_column_order(&payload), order);
    assert_eq!(parse_table_column_order(&json!({ "version": 1, "order": ["a", 3, "b"] })), ["a", "b"]);
    for bad in
        [json!({ "version": 2, "order": ["a"] }), json!({ "version": 1, "order": "a" }), json!(["a"]), Value::Null]
    {
        assert!(parse_table_column_order(&bad).is_empty(), "{bad}");
    }
    assert_eq!(table_column_order_scope_key("c1", "app", Some(" public "), "users"), "c1\u{1}app\u{1}public\u{1}users");
    assert_eq!(table_column_order_scope_key("c1", "app", Some("  "), "users"), "c1\u{1}app\u{1}app\u{1}users");
    assert_eq!(table_column_order_scope_key("c1", "app", None, "users"), "c1\u{1}app\u{1}app\u{1}users");
}

/// `filteredColumnRowIds` (`TSE:1092`): name or comment, trimmed and case-folded; a blank query
/// matches nothing.
#[test]
fn search_matches_name_and_comment_case_insensitive() {
    let mut columns = vec![draft("user_id", true), draft("title", true), draft("body", true)];
    columns[2].comment = "The Display TEXT".into();
    assert_eq!(column_search_matches(&columns, "  ID "), ["user_id"]);
    assert_eq!(column_search_matches(&columns, "display"), ["body"]);
    assert_eq!(column_search_matches(&columns, "t"), ["title", "body"]);
    assert!(column_search_matches(&columns, "   ").is_empty());
    assert!(column_search_matches(&columns, "zzz").is_empty());
}

/// `scrollToColumnSearchMatch` (`TSE:3079-3080`): the first match from nothing, then forward and
/// backward with wrap-around.
#[test]
fn next_match_wraps() {
    let matches: Vec<String> = ["a", "b", "c"].map(String::from).into();
    assert_eq!(next_search_match(&matches, None, 1).as_deref(), Some("a"));
    assert_eq!(next_search_match(&matches, Some("a"), 1).as_deref(), Some("b"));
    assert_eq!(next_search_match(&matches, Some("c"), 1).as_deref(), Some("a"));
    assert_eq!(next_search_match(&matches, Some("a"), -1).as_deref(), Some("c"));
    assert_eq!(next_search_match(&matches, None, -1).as_deref(), Some("b"), "(-1 - 1 + 3) % 3");
    assert_eq!(next_search_match(&matches, Some("gone"), 1).as_deref(), Some("a"));
    assert_eq!(next_search_match(&matches[..1], None, -1).as_deref(), Some("a"));
    assert_eq!(next_search_match(&[], None, 1), None);
}

// ---------------------------------------------------------------------------------------------
// Fakes
// ---------------------------------------------------------------------------------------------

fn ok<T: 'static>(value: T) -> LocalBoxFuture<'static, Result<T, String>> {
    Box::pin(async move { Ok(value) })
}

fn column_info(name: &str, data_type: &str, primary: bool) -> ColumnInfo {
    serde_json::from_value(json!({
        "name": name, "data_type": data_type, "is_nullable": !primary, "column_default": null,
        "is_primary_key": primary, "extra": null, "comment": null, "numeric_precision": null,
        "numeric_scale": null, "character_maximum_length": null,
    }))
    .expect("column")
}

/// Answers at once with the given columns and no secondary rows.
struct Fake(Vec<ColumnInfo>);

impl StructureMetadataBackend for Fake {
    fn ensure_connected(&self, _: &str) -> LocalBoxFuture<'static, Result<(), String>> {
        ok(())
    }
    fn columns(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ColumnInfo>, String>> {
        ok(self.0.clone())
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
        _: String,
        _: Option<usize>,
    ) -> LocalBoxFuture<'static, Result<QueryResult, String>> {
        Box::pin(async { Err("no query".to_string()) })
    }
}

struct NoPorts;

impl StructureApplyPorts for NoPorts {
    fn run_guarded(
        &mut self,
        _: &StructureTarget,
        _: String,
        _: LocalBoxFuture<'static, Result<ApplyExec, String>>,
    ) -> LocalBoxFuture<'static, Guarded<ApplyExec>> {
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

/// Services and the settings store over a temp data dir (the local order lives in `ui:` rows).
fn install_settings(cx: &mut TestAppContext, dir: &Path) {
    cx.executor().allow_parking();
    let services = services::open(AppPaths::at(dir.join("data"))).expect("services");
    let settings = SettingsStore::open(services.storage.clone(), services::runtime().unwrap()).expect("settings");
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(I18n::new(Locale::En));
        cx.set_global(EditorSettingsView::defaults());
        cx.set_global(services);
        cx.set_global(settings);
    });
}

// ---------------------------------------------------------------------------------------------
// The editor alone
// ---------------------------------------------------------------------------------------------

struct Shell {
    editor: Entity<StructureEditor>,
    cx: VisualTestContext,
}

/// An editor of `public.users` on a `db_type` connection in a 1280x800 window, loaded.
fn open_shell(cx: &mut TestAppContext, dir: &Path, db_type: &str, columns: Vec<ColumnInfo>) -> Shell {
    install_settings(cx, dir);
    let ctx = context(db_type, (db_type == "mysql").then_some("mysql"), "users");
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let backend: Rc<dyn StructureMetadataBackend> = Rc::new(Fake(columns));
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
    let mut shell = Shell { editor, cx };
    let editor = shell.editor.clone();
    shell.cx.update(|window, cx| editor.update(cx, |editor, cx| editor.ensure_started(window, cx)));
    shell.wait(|editor| !editor.state().loading && !editor.state().secondary.any() && editor.columns_grid().is_some());
    shell
}

impl Shell {
    fn wait(&mut self, mut done: impl FnMut(&StructureEditor) -> bool) {
        let editor = self.editor.clone();
        wait_until(&mut self.cx, |cx| cx.update(|_, cx| done(editor.read(cx))));
    }

    fn read<R>(&mut self, f: impl FnOnce(&StructureEditor, &gpui_kit::App) -> R) -> R {
        let editor = self.editor.clone();
        self.cx.update(|_, cx| f(editor.read(cx), cx))
    }

    fn update(
        &mut self,
        f: impl FnOnce(&mut StructureEditor, &mut gpui_kit::Window, &mut gpui_kit::Context<StructureEditor>),
    ) {
        let editor = self.editor.clone();
        self.cx.update(|window, cx| editor.update(cx, |editor, cx| f(editor, window, cx)));
        self.cx.run_until_parked();
    }

    fn names(&mut self) -> Vec<String> {
        self.read(|editor, _| editor.state().draft.columns.iter().map(|column| column.name.clone()).collect())
    }

    /// The stored local order row of this table, when the settings store has it.
    fn stored_order(&mut self) -> Option<Vec<String>> {
        self.read(|editor, cx| cached_table_column_order(&editor.local_column_order_scope_key(), cx))
    }

    /// Time passes: the timers (the 300 ms preview debounce, the 1800 ms highlight) run.
    fn advance(&mut self, millis: u64) {
        self.cx.executor().advance_clock(Duration::from_millis(millis));
        self.cx.run_until_parked();
    }

    /// Lets the preview debounce run, waits for the preview to settle and returns its statements.
    fn settled_statements(&mut self) -> Vec<String> {
        self.advance(300);
        self.wait(|editor| !editor.state().preview.pending && !editor.state().preview.loading);
        self.read(|editor, _| editor.state().preview.statements.clone())
    }
}

fn three_columns() -> Vec<ColumnInfo> {
    vec![column_info("id", "int", true), column_info("name", "text", false), column_info("email", "text", false)]
}

/// Review Focus 5 (`TSE:2669`, `:2703-2710`): PostgreSQL cannot reorder physically, so a move writes
/// the local order key and the preview has no statement.
#[gpui_kit::test]
fn local_reorder_writes_key_and_no_sql(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut shell = open_shell(cx, dir.path(), "postgres", three_columns());
    shell.update(|editor, window, cx| editor.move_column_to(1, 3, window, cx));
    assert_eq!(shell.names(), ["id", "email", "name"]);
    assert_eq!(
        shell.stored_order(),
        Some(["id\u{0}0", "email\u{0}0", "name\u{0}0"].map(String::from).to_vec()),
        "the key holds the new order"
    );
    assert!(shell.settled_statements().is_empty(), "a local reorder emits no SQL");
}

/// Review Focus 5: MySQL reorders physically, so a move emits SQL and writes no local key.
#[gpui_kit::test]
fn physical_reorder_emits_sql_and_no_key(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut shell = open_shell(cx, dir.path(), "mysql", three_columns());
    shell.update(|editor, window, cx| editor.move_column_to(1, 3, window, cx));
    assert_eq!(shell.names(), ["id", "email", "name"]);
    assert!(!shell.settled_statements().is_empty(), "a physical reorder emits SQL");
    assert_eq!(shell.stored_order(), None, "no local order row");
    let key = shell.read(|editor, _| format!("{TABLE_ORDER_PREFIX}{}", editor.local_column_order_scope_key()));
    assert!(shell.read(|_, cx| cx.global::<SettingsStore>().raw(&key).is_none()));
    assert!(!shell.read(|editor, _| editor.local_column_order_notice_shown()), "no notice without a local order");
}

/// Review Focus 5 (`TSE:2711-2714`): the local-order notice shows once per editor, for 4000 ms.
#[gpui_kit::test]
fn local_order_notice_once_per_editor(cx: &mut TestAppContext) {
    assert_eq!(LOCAL_COLUMN_ORDER_NOTICE, Duration::from_millis(4_000));
    let dir = tempfile::tempdir().unwrap();
    let mut shell = open_shell(cx, dir.path(), "postgres", three_columns());
    let notice = shell.read(|_, cx| dbx_gpui::i18n::t(cx, "structureEditor.localColumnOrderNotice"));
    shell.update(|editor, window, cx| editor.move_column_to(1, 3, window, cx));
    assert_eq!(shell.read(|_, cx| Toast::message(cx)), Some(notice));
    assert!(shell.read(|editor, _| editor.local_column_order_notice_shown()));
    // Another toast replaces it; a second move does not show the notice again.
    shell.update(|_, _, cx| Toast::show("other".into(), Duration::from_secs(60), cx));
    shell.update(|editor, window, cx| editor.move_column_to(0, 2, window, cx));
    assert_eq!(shell.names(), ["email", "id", "name"]);
    assert_eq!(shell.read(|_, cx| Toast::message(cx)).as_deref(), Some("other"));
}

/// `TSE:2706-2709`: moving back to the database order clears the stored row.
#[gpui_kit::test]
fn restoring_original_order_removes_key(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut shell = open_shell(cx, dir.path(), "postgres", three_columns());
    shell.update(|editor, window, cx| editor.move_column_to(1, 3, window, cx));
    assert!(shell.stored_order().is_some_and(|order| !order.is_empty()));
    // `name` (row 2) back above `email` (insertion 1).
    shell.update(|editor, window, cx| editor.move_column_to(2, 1, window, cx));
    assert_eq!(shell.names(), ["id", "name", "email"]);
    assert_eq!(shell.stored_order(), Some(Vec::new()), "the row reads as no order");
    let key = shell.read(|editor, _| format!("{TABLE_ORDER_PREFIX}{}", editor.local_column_order_scope_key()));
    assert_eq!(shell.read(|_, cx| cx.global::<SettingsStore>().raw(&key).cloned()), Some(Value::Null));
    // A drop next to a dimmed row is refused (`canDropColumnAt`): nothing moves, nothing is stored.
    shell.update(|editor, window, cx| {
        editor.toggle_drop_column(&editor.state().draft.columns[1].id.clone(), window, cx)
    });
    shell.update(|editor, window, cx| editor.move_column_to(0, 3, window, cx));
    assert_eq!(shell.names(), ["id", "name", "email"]);
}

/// `TSE:4335-4362`, `primaryKey.spec.ts:670`: the search box and Add Column come before Copy Fields;
/// the hints are Vue's texts.
#[gpui_kit::test]
fn shortcut_hints_on_add_copy_delete(cx: &mut TestAppContext) {
    assert_eq!(ADD_COLUMN_SHORTCUT_HINT, "Shift+Enter");
    assert_eq!(COPY_COLUMN_SHORTCUT_HINT, "⌘/Ctrl+D");
    assert_eq!(DROP_COLUMN_SHORTCUT_HINT, "⌘/Ctrl+Del");
    let dir = tempfile::tempdir().unwrap();
    let mut shell = open_shell(cx, dir.path(), "mysql", three_columns());
    let x = |shell: &mut Shell, selector: &'static str| {
        shell.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered")).left()
    };
    let (search, add, copy) = (
        x(&mut shell, "structure-column-search"),
        x(&mut shell, "structure-add-column"),
        x(&mut shell, "structure-copy-fields"),
    );
    assert!(search < add && add < copy, "search, Add Column, Copy Fields");
    // The copy and drop buttons of each row are drawn.
    assert!(shell.cx.debug_bounds("column-copy-1").is_some() && shell.cx.debug_bounds("column-drop-1").is_some());
}

/// `TSE:3070-3093`: typing filters, the count button shows the matches, Enter highlights the next
/// match and the highlight clears after 1800 ms.
#[gpui_kit::test]
fn search_box_counts_and_steps_through_matches(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut shell = open_shell(cx, dir.path(), "mysql", three_columns());
    let input = shell.read(|editor, _| editor.column_search_input()).expect("the search box");
    shell.cx.update(|window, cx| input.update(cx, |input, cx| input.focus(window, cx)));
    shell.cx.simulate_input("e");
    shell.cx.run_until_parked();
    assert_eq!(shell.read(|editor, _| editor.state().column_search.clone()), "e");
    assert!(shell.cx.debug_bounds("structure-column-search-next").is_some(), "the count button");
    let (name, email) = shell.read(|editor, _| {
        let columns = &editor.state().draft.columns;
        (columns[1].id.clone(), columns[2].id.clone())
    });
    shell.cx.simulate_keystrokes("enter");
    shell.cx.run_until_parked();
    assert_eq!(shell.read(|editor, _| editor.highlighted_column().map(str::to_string)), Some(name.clone()));
    shell.cx.simulate_keystrokes("enter");
    shell.cx.run_until_parked();
    assert_eq!(shell.read(|editor, _| editor.highlighted_column().map(str::to_string)), Some(email));
    shell.cx.simulate_keystrokes("shift-enter");
    shell.cx.run_until_parked();
    assert_eq!(shell.read(|editor, _| editor.highlighted_column().map(str::to_string)), Some(name));
    shell.advance(1_799);
    assert!(shell.read(|editor, _| editor.highlighted_column().is_some()), "only the last step's timer counts");
    shell.advance(1);
    assert_eq!(shell.read(|editor, _| editor.highlighted_column().map(str::to_string)), None);
}

/// `TSE:3251-3274`, `:4432-4441`: a right-click on a row of a multi-selection offers the batch
/// actions with counts; the copy puts each copy below its source.
#[gpui_kit::test]
fn right_click_on_batch_selection_offers_counts(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut shell = open_shell(cx, dir.path(), "mysql", three_columns());
    let (name, email) = shell.read(|editor, _| {
        let columns = &editor.state().draft.columns;
        (columns[1].id.clone(), columns[2].id.clone())
    });
    let grid = shell.read(|editor, _| editor.columns_grid()).expect("grid");
    let selection = RowSelection {
        selected: vec![name.clone(), email.clone()],
        active: Some(email.clone()),
        anchor: Some(name.clone()),
    };
    shell.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.set_selection(selection, cx)));
    shell.cx.run_until_parked();
    assert_eq!(shell.read(|editor, _| editor.state().column_selection.ids.clone()), [name.clone(), email.clone()]);

    // On the row's ordinal (the actions cell's left edge), clear of any input's own menu.
    let cell = shell.cx.debug_bounds(leak("form-grid-cell-1-0".to_string())).expect("the actions cell");
    let at = gpui_kit::point(cell.left() + px(4.), cell.center().y);
    shell.cx.simulate_event(MouseDownEvent {
        button: MouseButton::Right,
        position: at,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    shell.cx.simulate_event(MouseUpEvent {
        button: MouseButton::Right,
        position: at,
        modifiers: Modifiers::none(),
        click_count: 1,
    });
    shell.cx.run_until_parked();
    let menu = shell.read(|editor, cx| editor.open_column_menu(cx));
    assert_eq!(
        menu,
        Some((name.clone(), vec!["Copy selected fields (2)".to_string(), "Drop selected fields (2)".to_string()]))
    );

    shell.update(|editor, _, cx| editor.activate_column_menu_entry(0, cx));
    assert_eq!(shell.names(), ["id", "name", "name", "email", "email"]);
    assert_eq!(shell.read(|editor, cx| editor.open_column_menu(cx)), None, "the menu closed");
    let copies = shell.read(|editor, _| {
        let columns = &editor.state().draft.columns;
        (columns[2].id.clone(), columns[4].id.clone())
    });
    assert!(copies.0.starts_with("new:") && copies.1.starts_with("new:"));
}

// ---------------------------------------------------------------------------------------------
// The keys through a real workspace (R4: the focus inside a grid input)
// ---------------------------------------------------------------------------------------------

struct Keys {
    cx: VisualTestContext,
    editor: Entity<StructureEditor>,
}

/// A workspace with the structure tab of `users` on the SQLite connection `c1` in front; the fake
/// backend answers `id` (key) and `name`.
fn open_keys(cx: &mut TestAppContext, dir: &Path) -> Keys {
    install_settings(cx, dir);
    let file = dir.join("c1.db");
    rusqlite::Connection::open(&file)
        .unwrap()
        .execute_batch("CREATE TABLE users(id integer primary key, name text);")
        .unwrap();
    let sqlite: ConnectionConfig = serde_json::from_value(json!({
        "id": "c1", "name": "Conn c1", "db_type": "sqlite", "host": file.to_string_lossy(), "port": 0,
        "username": "", "password": "",
    }))
    .unwrap();
    let connections = cx.update(|cx| cx.global::<Services>().connections().clone());
    services::runtime().unwrap().block_on(connections.upsert(sqlite)).expect("save c1");
    cx.update(|cx| {
        dbx_gpui::editor::init(cx);
        cx.set_global(dbx_gpui::table_data::meta::TableMetaCache::new());
        cx.set_global(StructureTestBackend {
            backend: Rc::new(Fake(vec![column_info("id", "INTEGER", true), column_info("name", "TEXT", false)])),
            ports: Rc::new(|| Box::new(NoPorts) as Box<dyn StructureApplyPorts>),
        });
        dbx_gpui::workspace::shortcuts::init(cx);
    });
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        let workspace = cx.new(|cx| Workspace::new(window, cx));
        *out.borrow_mut() = Some(workspace.clone());
        gpui_kit::component::Root::new(workspace, window, cx)
    });
    let workspace: Entity<Workspace> = slot.borrow_mut().take().expect("workspace");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1280.), px(800.)));
    cx.update(|window, _| window.activate_window());
    let ready = workspace.clone();
    wait_until(&mut cx, |cx| {
        cx.update(|_, cx| ready.read(cx).connections_loaded() && ready.read(cx).open_tabs_ready())
    });
    let request = StructureTabRequest {
        connection_id: "c1".into(),
        database: "main".into(),
        schema: None,
        catalog: None,
        table_name: "users".into(),
        initial_tab: None,
        initial_target: None,
    };
    let opener = workspace.clone();
    let id = cx
        .update(|window, cx| opener.update(cx, |workspace, cx| workspace.open_table_structure(request, window, cx)))
        .expect("a structure tab");
    let editor = cx.update(|_, cx| workspace.read(cx).structure_editor(&id)).expect("the editor");
    let loaded = editor.clone();
    wait_until(&mut cx, |cx| {
        cx.update(|_, cx| {
            let editor = loaded.read(cx);
            editor.is_started()
                && !editor.state().loading
                && editor.state().draft.columns.len() == 2
                && editor.columns_grid().is_some()
        })
    });
    Keys { cx, editor }
}

impl Keys {
    fn read<R>(&mut self, f: impl FnOnce(&StructureEditor, &mut gpui_kit::Window, &gpui_kit::App) -> R) -> R {
        let editor = self.editor.clone();
        self.cx.update(|window, cx| f(editor.read(cx), window, cx))
    }

    fn columns(&mut self) -> Vec<ColumnDraft> {
        self.read(|editor, _, _| editor.state().draft.columns.clone())
    }

    fn name_col(&mut self) -> usize {
        self.read(|editor, _, _| {
            visible_column_fields(editor.context()).iter().position(|(field, _)| *field == ColumnField::Name)
        })
        .expect("a name column")
    }

    /// Focuses row `row`'s name input as a click or Tab does (the grid's shared editor).
    fn focus_name(&mut self, row: usize) {
        let col = self.name_col();
        let grid = self.read(|editor, _, _| editor.columns_grid()).expect("grid");
        self.cx.update(|window, cx| grid.update(cx, |grid, cx| grid.focus_cell(CellRef { row, col }, window, cx)));
        self.cx.run_until_parked();
    }

    /// The row whose name input has the focus.
    fn editing_row(&mut self) -> Option<usize> {
        let grid = self.read(|editor, _, _| editor.columns_grid()).expect("grid");
        self.cx.update(|window, cx| {
            let grid = grid.read(cx);
            let focused = grid.editor().read(cx).focus_handle(cx).is_focused(window);
            grid.editing_cell().filter(|_| focused).map(|cell| cell.row)
        })
    }

    fn keys(&mut self, keystrokes: &str) {
        self.cx.simulate_keystrokes(keystrokes);
        self.cx.run_until_parked();
    }
}

/// `primaryKey.spec.ts:691`: Shift+Enter in a name input adds a field below it and focuses its
/// name. The input binds Shift+Enter itself, so this goes through the interceptor.
#[gpui_kit::test]
fn shift_enter_adds_below_focused_input(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut keys = open_keys(cx, dir.path());
    keys.focus_name(0);
    let id = keys.columns()[0].id.clone();
    assert_eq!(keys.read(|editor, window, cx| editor.focused_column_input(window, cx)).map(|f| f.id), Some(id));
    keys.keys("shift-enter");
    let columns = keys.columns();
    assert_eq!(columns.len(), 3);
    assert!(columns[1].id.starts_with("new:") && columns[1].name.is_empty(), "the new field is right below");
    assert_eq!(keys.editing_row(), Some(1), "its name input has the focus");
    assert_eq!(keys.read(|editor, _, _| editor.state().column_selection.ids.clone()), [columns[1].id.clone()]);
}

/// `primaryKey.spec.ts:705`: Mod+D copies the focused field below it and focuses the copy.
#[gpui_kit::test]
fn mod_d_copies_focused_row(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut keys = open_keys(cx, dir.path());
    keys.focus_name(1);
    keys.keys("cmd-d");
    let columns = keys.columns();
    assert_eq!(columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["id", "name", "name"]);
    assert!(columns[2].id.starts_with("new:") && columns[2].original.is_none());
    assert_eq!(keys.editing_row(), Some(2));
}

/// `primaryKey.spec.ts:736`: Mod+Delete in a persisted field's input marks it for drop.
#[gpui_kit::test]
fn mod_delete_marks_persisted_row(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut keys = open_keys(cx, dir.path());
    keys.focus_name(1);
    keys.keys("cmd-delete");
    let columns = keys.columns();
    assert_eq!(columns.len(), 2);
    assert!(columns[1].marked_for_drop, "the persisted field is marked for drop");
    // B3: the dropped row's name input is disabled at once (`isColumnNameDisabled`): typing on
    // renames nothing, and the grid's edit on that row is gone.
    keys.cx.simulate_input("x");
    keys.cx.run_until_parked();
    assert_eq!(keys.columns()[1].name, "name", "a dropped column is not renamed");
    let grid = keys.read(|editor, _, _| editor.columns_grid()).expect("grid");
    let editing = keys.cx.update(|_, cx| grid.read(cx).editing_cell());
    assert!(editing.is_none_or(|cell| cell.row != 1), "no edit is open on the dropped row");
    // The key column cannot drop (`canDropColumn`): the key goes on to the input.
    keys.focus_name(0);
    keys.keys("ctrl-delete");
    assert!(!keys.columns()[0].marked_for_drop);
}

/// `primaryKey.spec.ts:719-774`: Ctrl+Backspace edits text; Cmd+Backspace edits non-empty text and
/// removes an unsaved field only once its input is empty.
#[gpui_kit::test]
fn ctrl_backspace_keeps_text_editing(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut keys = open_keys(cx, dir.path());
    let add = keys.cx.debug_bounds("structure-add-column").expect("Add Column").center();
    keys.cx.simulate_click(add, Modifiers::none());
    keys.cx.run_until_parked();
    assert_eq!(keys.columns().len(), 3);
    assert_eq!(keys.editing_row(), Some(2), "Add Column focuses the new name");
    keys.cx.simulate_input("name");
    keys.cx.run_until_parked();
    assert_eq!(keys.columns()[2].name, "name");

    keys.keys("ctrl-backspace");
    assert_eq!(keys.columns().len(), 3, "Ctrl+Backspace keeps the field");
    if !cfg!(target_os = "macos") {
        // B10: off macOS Ctrl+Backspace is the input's word delete, which emptied the name; type it
        // again so the next Cmd+Backspace meets text.
        keys.cx.simulate_input("name");
        keys.cx.run_until_parked();
    }
    keys.keys("cmd-backspace");
    assert_eq!(keys.columns().len(), 3, "Cmd+Backspace on text keeps the field");
    if cfg!(target_os = "macos") {
        // The input's own Cmd+Backspace (macOS only) ran: delete to the line start.
        assert_eq!(keys.columns()[2].name, "");
    } else {
        let input = keys.read(|editor, _, _| editor.columns_grid()).expect("grid");
        keys.cx.update(|window, cx| {
            let editor = input.read(cx).editor().clone();
            editor.update(cx, |editor, cx| editor.set_value("", window, cx));
        });
        keys.cx.simulate_input("x");
        keys.keys("backspace");
    }
    keys.keys("cmd-backspace");
    assert_eq!(keys.columns().len(), 2, "Cmd+Backspace on an empty input removes the unsaved field");
}

/// R4 with the focus in a Custom cell's input (a new column's default value; SQLite cannot alter an
/// existing column's default, so that input is disabled there): Shift+Enter adds below that row,
/// Mod+D copies it.
#[gpui_kit::test]
fn shift_enter_in_cell_input_adds_below(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut keys = open_keys(cx, dir.path());
    let add = keys.cx.debug_bounds("structure-add-column").expect("Add Column").center();
    keys.cx.simulate_click(add, Modifiers::none());
    keys.cx.run_until_parked();
    let id = keys.columns()[2].id.clone();
    let input = keys.read(|editor, _, _| editor.cell_input(&id, "default")).expect("the default input");
    keys.cx.update(|window, cx| input.update(cx, |input, cx| input.focus(window, cx)));
    keys.cx.run_until_parked();
    assert_eq!(keys.read(|editor, window, cx| editor.focused_column_input(window, cx)).map(|f| f.id), Some(id.clone()));
    keys.keys("shift-enter");
    let columns = keys.columns();
    assert_eq!(columns.len(), 4);
    assert!(columns[3].id.starts_with("new:") && columns[3].id != id, "the new field is below the focused one");
    // An existing column's disabled default input is not a focused column (`TSE:3809`).
    let first = keys.columns()[0].id.clone();
    let disabled = keys.read(|editor, _, _| editor.cell_input(&first, "default")).expect("the default input");
    keys.cx.update(|window, cx| disabled.update(cx, |input, cx| input.focus(window, cx)));
    keys.cx.run_until_parked();
    assert_eq!(keys.read(|editor, window, cx| editor.focused_column_input(window, cx)), None);
}

/// `TSE:3864-3868`: Mod+N adds a column on the Columns tab wherever the focus is.
#[gpui_kit::test]
fn mod_n_adds_a_column(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut keys = open_keys(cx, dir.path());
    keys.keys("cmd-n");
    let columns = keys.columns();
    assert_eq!(columns.len(), 3);
    assert!(columns[2].id.starts_with("new:"), "appended without a selection");
    // SQLite keeps the local order: an add stores it without the notice (`persistLocalColumnOrder(false)`).
    assert!(!keys.read(|editor, _, _| editor.local_column_order_notice_shown()));
}
