//! Tests of inline editing in the grid (P2.6 Task 5): starting, committing and cancelling an edit,
//! the inline bulk edit, Set NULL, undo / redo, the row-status paint and the toolbar badges.
//! Written, not run (the owner's rule); the checkpoint run covers them.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use dbx_core::db::ColumnInfo;
use dbx_core::models::connection::DatabaseType;
use dbx_core::sql_editability::QueryEditabilityReason;
use gpui_kit::{
    div, prelude::*, px, size, Bounds, Context, Entity, IntoElement, Modifiers, MouseButton, MouseDownEvent, Pixels,
    Render, TestAppContext, VisualTestContext, Window,
};
use serde_json::{json, Value};

use super::delegate::over;
use super::edit::pending::{RowRef, RowStatus};
use super::edit::{CellEditor, EditTarget};
use super::*;
use crate::table_data::TableMeta;
use crate::theme::DbxTheme;

fn compact(value: Value) -> Arc<CompactResult> {
    let mut value = value;
    value["affected_rows"] = json!(0);
    value["execution_time_ms"] = json!(1);
    let result: dbx_core::db::QueryResult = serde_json::from_value(value).expect("result");
    Arc::new(CompactResult::from(result))
}

fn column(name: &str, data_type: &str, primary: bool, nullable: bool, default: Option<&str>) -> ColumnInfo {
    serde_json::from_value(json!({
        "name": name, "data_type": data_type, "is_nullable": nullable, "column_default": default,
        "is_primary_key": primary, "extra": null, "comment": null, "numeric_precision": null,
        "numeric_scale": null, "character_maximum_length": null,
    }))
    .expect("column")
}

/// `items(id integer primary key, name text, flag boolean, note text default 'n/a')`, 4 rows.
fn items() -> Arc<CompactResult> {
    compact(json!({
        "columns": ["id", "name", "flag", "note"],
        "column_types": ["integer", "text", "boolean", "text"],
        "rows": [[1, "a", true, null], [2, "b", false, "x"], [3, "c", null, "y"], [4, "d", true, "z"]],
    }))
}

fn items_meta(keys: &[&str]) -> Arc<TableMeta> {
    Arc::new(TableMeta {
        catalog: None,
        database: "main".into(),
        schema: None,
        table_name: "items".into(),
        table_type: "TABLE".into(),
        columns: vec![
            column("id", "integer", true, false, None),
            column("name", "text", false, true, None),
            column("flag", "boolean", false, true, None),
            column("note", "text", false, true, Some("'n/a'")),
        ],
        indexes: Vec::new(),
        primary_keys: keys.iter().map(|key| key.to_string()).collect(),
    })
}

fn target(result: &CompactResult, keys: &[&str]) -> EditTarget {
    EditTarget::new(
        items_meta(keys),
        Some(DatabaseType::Sqlite),
        None,
        None,
        "c1".into(),
        &result.columns,
        None,
        true,
        true,
    )
}

fn editable_source(context: GridContext, keys: &[&str]) -> GridSource {
    let result = items();
    let edit = Some(target(&result, keys));
    GridSource { db_type: Some(DatabaseType::Sqlite), context, edit, ..GridSource::new(result) }
}

struct Host(Entity<DataGrid>);

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

struct Mounted {
    grid: Entity<DataGrid>,
    cx: VisualTestContext,
    events: Rc<RefCell<Vec<DataGridEvent>>>,
}

impl Mounted {
    fn bounds(&mut self, selector: &str) -> Bounds<Pixels> {
        let owned = selector.to_string();
        self.cx.debug_bounds(Box::leak(owned.into_boxed_str())).unwrap_or_else(|| panic!("no element {selector}"))
    }

    fn has(&mut self, selector: &str) -> bool {
        let owned = selector.to_string();
        self.cx.debug_bounds(Box::leak(owned.into_boxed_str())).is_some()
    }

    fn settle(&mut self) {
        self.cx.run_until_parked();
    }

    fn grid<R>(&mut self, f: impl FnOnce(&mut DataGrid, &mut Window, &mut Context<DataGrid>) -> R) -> R {
        let grid = self.grid.clone();
        let out = self.cx.update(|window, cx| grid.update(cx, |grid, cx| f(grid, window, cx)));
        self.settle();
        out
    }

    fn read<R>(&mut self, f: impl FnOnce(&DataGrid, &gpui_kit::App) -> R) -> R {
        let grid = self.grid.clone();
        self.cx.update(|_, cx| f(grid.read(cx), cx))
    }

    fn click_cell(&mut self, row: usize, col: usize, modifiers: Modifiers) {
        let center = self.bounds(&format!("grid-td-{row}-{col}")).center();
        self.cx.simulate_click(center, modifiers);
        self.settle();
    }

    fn double_click_cell(&mut self, row: usize, col: usize) {
        let position = self.bounds(&format!("grid-td-{row}-{col}")).center();
        for click_count in [1, 2] {
            self.cx.simulate_event(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::none(),
                click_count,
                first_mouse: false,
            });
            self.cx.simulate_event(gpui_kit::MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::none(),
                click_count,
            });
        }
        self.settle();
    }

    fn editing(&mut self) -> Option<(RowRef, usize)> {
        self.read(|grid, _| grid.editing_cell())
    }

    /// Types into the open text editor.
    fn type_text(&mut self, text: &str) {
        let editor = self.read(|grid, _| grid.editor().cloned()).expect("an open editor");
        let CellEditor::Text { input, .. } = editor else { panic!("a text editor") };
        let text = text.to_owned();
        self.cx.update(|window, cx| input.update(cx, |state, cx| state.set_value(text, window, cx)));
        self.settle();
    }

    fn text(&mut self, row: usize, col: usize) -> String {
        self.read(|grid, cx| grid.table().read(cx).delegate().cell_text_at(row, col).to_string())
    }

    fn paint(&mut self, row: usize, col: usize, theme: &DbxTheme) -> super::delegate::CellPaint {
        let theme = theme.clone();
        self.read(move |grid, cx| grid.table().read(cx).delegate().cell_paint(row, col, &theme))
    }

    fn gutter(&mut self, row: usize, theme: &DbxTheme) -> (gpui_kit::Rgba, bool, gpui_kit::Rgba) {
        let theme = theme.clone();
        self.read(move |grid, cx| grid.table().read(cx).delegate().gutter_paint(row, &theme))
    }
}

fn mount(cx: &mut TestAppContext, source: GridSource, dark: bool) -> Mounted {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(crate::i18n::I18n::new(crate::i18n::Locale::En));
    });
    let events: Rc<RefCell<Vec<DataGridEvent>>> = Rc::default();
    let sink = events.clone();
    let slot: Rc<RefCell<Option<Entity<DataGrid>>>> = Rc::default();
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        crate::theme::apply_dark(dark, window, cx);
        let grid = cx.new(|cx| DataGrid::new(source, window, cx));
        cx.subscribe(&grid, move |_, _, event: &DataGridEvent, _| sink.borrow_mut().push(event.clone())).detach();
        *out.borrow_mut() = Some(grid.clone());
        let host = cx.new(|_| Host(grid));
        gpui_kit::component::Root::new(host, window, cx)
    });
    let grid = slot.borrow_mut().take().expect("grid");
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1000.), px(600.)));
    cx.run_until_parked();
    Mounted { grid, cx, events }
}

fn table_data(cx: &mut TestAppContext) -> Mounted {
    mount(cx, editable_source(GridContext::TableData, &["id"]), false)
}

#[gpui_kit::test]
fn double_click_and_enter_start_edit(cx: &mut TestAppContext) {
    let mut m = table_data(cx);
    m.double_click_cell(0, 1);
    assert_eq!(m.editing(), Some((RowRef::Source(0), 1)));
    assert!(m.has("grid-editor"));
    // The editor occupies the cell.
    let (cell, editor) = (m.bounds("grid-td-0-1"), m.bounds("grid-editor"));
    assert!(editor.size.height <= cell.size.height && editor.left() >= cell.left());
    m.cx.simulate_keystrokes("escape");
    m.settle();
    assert_eq!(m.editing(), None);
    // Enter edits the selection's cell; the grid has the focus again after Escape.
    m.click_cell(1, 1, Modifiers::none());
    m.cx.simulate_keystrokes("enter");
    m.settle();
    assert_eq!(m.editing(), Some((RowRef::Source(1), 1)));
}

#[gpui_kit::test]
fn esc_cancels_enter_commits(cx: &mut TestAppContext) {
    let mut m = table_data(cx);
    m.click_cell(0, 1, Modifiers::none());
    m.cx.simulate_keystrokes("enter");
    m.settle();
    m.type_text("changed");
    m.cx.simulate_keystrokes("escape");
    m.settle();
    assert_eq!(m.text(0, 1), "a", "Escape keeps the value");
    assert_eq!(m.read(|grid, _| grid.pending().count()), 0);

    m.cx.simulate_keystrokes("enter");
    m.settle();
    m.type_text("changed");
    m.cx.simulate_keystrokes("enter");
    m.settle();
    assert_eq!(m.editing(), None);
    assert_eq!(m.text(0, 1), "changed");
    assert!(m.read(|grid, _| grid.pending().is_dirty(RowRef::Source(0), 1)));
    // The rows are untouched: the value lives in the overlay.
    assert_eq!(m.read(|grid, _| grid.result().rows.value(0, 1)), Some(json!("a")));
    assert!(m.events.borrow().iter().any(|event| matches!(event, DataGridEvent::PendingChanged { count: 1, .. })));
}

/// Vue has no single-cell type-to-edit: typing starts the inline bulk edit over a multi-cell
/// selection (`dataGridInlineBulkEditValue`), whose commit fills every editable selected cell.
#[gpui_kit::test]
fn type_to_edit_replaces_value(cx: &mut TestAppContext) {
    let mut m = table_data(cx);
    m.click_cell(0, 1, Modifiers::none());
    m.cx.simulate_keystrokes("q");
    m.settle();
    assert_eq!(m.editing(), None, "one selected cell: no type-to-edit");

    m.click_cell(2, 1, Modifiers::shift());
    m.cx.simulate_keystrokes("q");
    m.settle();
    assert_eq!(m.editing(), Some((RowRef::Source(0), 1)));
    let editor = m.read(|grid, cx| grid.editor().map(|editor| editor.text(cx)));
    assert_eq!(editor.as_deref(), Some("q"));
    m.cx.simulate_keystrokes("enter");
    m.settle();
    assert_eq!((m.text(0, 1), m.text(1, 1), m.text(2, 1)), ("q".into(), "q".into(), "q".into()));
    // One undo step for the whole fill.
    m.grid(|grid, _, cx| assert!(grid.undo(cx)));
    assert_eq!(m.text(1, 1), "b");
}

#[gpui_kit::test]
fn undo_redo_shortcuts(cx: &mut TestAppContext) {
    let mut m = table_data(cx);
    m.click_cell(0, 1, Modifiers::none());
    m.cx.simulate_keystrokes("enter");
    m.settle();
    m.type_text("x1");
    m.cx.simulate_keystrokes("enter");
    m.settle();
    m.cx.simulate_keystrokes("cmd-z");
    m.settle();
    assert_eq!(m.text(0, 1), "a");
    m.cx.simulate_keystrokes("cmd-shift-z");
    m.settle();
    assert_eq!(m.text(0, 1), "x1");
    // Not while a cell is being edited.
    m.cx.simulate_keystrokes("enter");
    m.settle();
    m.grid(|grid, _, cx| assert!(!grid.undo(cx)));
}

#[gpui_kit::test]
fn set_null_over_selection(cx: &mut TestAppContext) {
    let mut m = table_data(cx);
    m.click_cell(0, 0, Modifiers::none());
    m.click_cell(1, 1, Modifiers::shift());
    m.grid(|grid, _, cx| grid.set_selection_null(cx));
    // The key column is editable here (SQLite); every selected cell is NULL now.
    assert_eq!(m.read(|grid, _| grid.pending().value(RowRef::Source(1), 1).cloned()), Some(Value::Null));
    assert_eq!(m.text(1, 1), "NULL");
    m.grid(|grid, _, cx| assert!(grid.undo(cx)));
    assert_eq!(m.read(|grid, _| grid.pending().count()), 0, "one undo step");
    // The menu row is there and enabled with an editable selection.
    let entries = m.read(|grid, _| grid.cell_menu_entries(1));
    let set_null = entries.iter().find(|entry| entry.key == "grid.setNull").expect("Set NULL");
    assert!(set_null.enabled);
    let bulk = entries.iter().find(|entry| entry.key == "grid.bulkEditSelection").expect("Bulk Edit");
    assert!(!bulk.enabled, "R7");
    assert!(entries.iter().any(|entry| entry.key == "grid.clearSelection"));
}

#[gpui_kit::test]
fn dirty_cell_and_gutter_colours(cx: &mut TestAppContext) {
    for dark in [false, true] {
        let mut m = mount(cx, editable_source(GridContext::TableData, &["id"]), dark);
        let theme = if dark { DbxTheme::dark() } else { DbxTheme::light() };
        m.grid(|grid, _, cx| {
            grid.update_pending(cx, |pending| pending.set_cell(RowRef::Source(0), 1, json!("z"), &json!("a")))
        });
        let paint = m.paint(0, 1, &theme);
        assert!(paint.dirty);
        assert_eq!(paint.fill, over(theme.grid.cell_dirty, theme.background));
        assert_eq!(m.gutter(0, &theme).0, theme.grid.row_number_edited);
        assert_eq!(m.gutter(0, &theme).2, theme.grid.row_number_text_edited);
        // Selected + dirty.
        m.click_cell(0, 1, Modifiers::none());
        assert_eq!(m.paint(0, 1, &theme).fill, over(theme.grid.cell_selected_dirty, theme.background));
        // Clean neighbours keep their fills.
        assert_eq!(m.paint(2, 0, &theme).fill, theme.background);
    }
    // The exact Vue values.
    let light = DbxTheme::light();
    assert_eq!(light.grid.cell_dirty, gpui_kit::rgb(0xfff8e6));
    assert_eq!(light.grid.row_number_edited, gpui_kit::rgb(0xfdf1db));
    assert_eq!(DbxTheme::dark().grid.cell_dirty, gpui_kit::rgb(0x5e4b1a));
}

#[gpui_kit::test]
fn deleted_row_struck_through(cx: &mut TestAppContext) {
    let mut m = table_data(cx);
    let theme = DbxTheme::light();
    m.grid(|grid, _, cx| grid.update_pending(cx, |pending| pending.delete_rows(&[RowRef::Source(1)])));
    let paint = m.paint(1, 1, &theme);
    assert!(paint.strike);
    assert_eq!(paint.fill, super::delegate::faded(&theme, true, theme.grid.row_deleted));
    assert_eq!(m.gutter(1, &theme).2, crate::theme::with_opacity(theme.destructive, 0.7));
    // A deleted row is not editable.
    m.click_cell(1, 1, Modifiers::none());
    m.cx.simulate_keystrokes("enter");
    m.settle();
    assert_eq!(m.editing(), None);
}

#[gpui_kit::test]
fn new_row_fill(cx: &mut TestAppContext) {
    let mut m = table_data(cx);
    let theme = DbxTheme::light();
    let row = m.grid(|grid, _, cx| grid.update_pending(cx, |pending| pending.add_rows(1, None, 4)));
    assert_eq!(row, Some(RowRef::New(1)));
    // Appended after the four result rows.
    assert_eq!(m.read(|grid, _| grid.display_rows()), 5);
    assert_eq!(m.paint(4, 1, &theme).fill, theme.grid.row_new);
    assert_eq!(m.gutter(4, &theme).0, theme.grid.row_number_new);
    assert_eq!(DbxTheme::light().grid.row_new, gpui_kit::rgb(0xf3f3f3));
    assert_eq!(DbxTheme::dark().grid.row_number_new, gpui_kit::rgb(0x212d28));
}

#[gpui_kit::test]
fn default_placeholder_in_new_row(cx: &mut TestAppContext) {
    let mut m = table_data(cx);
    m.grid(|grid, _, cx| grid.update_pending(cx, |pending| pending.add_rows(1, None, 4)));
    // `note` has a default; `name` has none and shows NULL.
    assert_eq!(m.text(4, 3), "'n/a'");
    assert_eq!(m.text(4, 1), "NULL");
    // Editing the new row keeps the result untouched.
    m.click_cell(4, 1, Modifiers::none());
    m.cx.simulate_keystrokes("enter");
    m.settle();
    m.type_text("fresh");
    m.cx.simulate_keystrokes("enter");
    m.settle();
    assert_eq!(m.text(4, 1), "fresh");
    assert_eq!(m.read(|grid, _| grid.result().rows.len()), 4);
}

#[gpui_kit::test]
fn boolean_cell_opens_the_dropdown(cx: &mut TestAppContext) {
    let mut m = table_data(cx);
    m.double_click_cell(0, 2);
    assert_eq!(m.read(|grid, _| grid.editor().map(|editor| editor.debug_kind())), Some("choice"));
    assert!(m.has("grid-editor-choice-list"));
    // The NULL row is there (nullable column); picking it commits NULL.
    let null = m.bounds("grid-editor-choice-null").center();
    m.cx.simulate_click(null, Modifiers::none());
    m.settle();
    assert_eq!(m.editing(), None);
    assert_eq!(m.read(|grid, _| grid.pending().value(RowRef::Source(0), 2).cloned()), Some(Value::Null));
}

#[gpui_kit::test]
fn view_tab_has_no_edit_ui(cx: &mut TestAppContext) {
    // A view (or any grid without a save target) is read-only: no editor, no badges, no hover.
    let mut m = mount(cx, GridSource { context: GridContext::TableData, ..GridSource::new(items()) }, false);
    m.double_click_cell(0, 1);
    assert_eq!(m.editing(), None);
    m.cx.simulate_keystrokes("enter");
    m.settle();
    assert_eq!(m.editing(), None);
    assert!(!m.has("grid-badge-readonly") && !m.has("grid-badge-keyless"));
    let theme = DbxTheme::light();
    assert_eq!(m.paint(0, 1, &theme).hover, None);
    let entries = m.read(|grid, _| grid.cell_menu_entries(1));
    assert!(!entries.iter().any(|entry| entry.key == "grid.setNull"));
}

#[gpui_kit::test]
fn keyless_badge_on_keyless_sqlite_table(cx: &mut TestAppContext) {
    let mut m = mount(cx, editable_source(GridContext::TableData, &[]), false);
    assert!(m.has("grid-badge-keyless"));
    assert_eq!(m.bounds("grid-badge-keyless").size.height, px(20.));
    let mut keyed = mount(cx, editable_source(GridContext::TableData, &["id"]), false);
    assert!(!keyed.has("grid-badge-keyless"));
}

#[gpui_kit::test]
fn readonly_badge_tooltip_text(cx: &mut TestAppContext) {
    let source =
        GridSource { read_only_reason: Some(QueryEditabilityReason::ComplexSource), ..GridSource::new(items()) };
    let mut m = mount(cx, source, false);
    m.grid(|grid, _, cx| {
        let slot: AnyViewSlot = Rc::new(|_, _, _| div().into_any_element());
        grid.set_toolbar_slots(Some(slot.clone()), Some(slot), cx)
    });
    assert!(m.has("grid-badge-readonly"));
    assert_eq!(m.bounds("grid-badge-readonly").size.height, px(20.));
    let tooltip = m.cx.update(|_, cx| crate::i18n::t(cx, "grid.queryEditUnsupported.complex-source"));
    assert!(!tooltip.is_empty() && tooltip != "grid.queryEditUnsupported.complex-source");
    // Editable results show no badge.
    m.grid(|grid, _, cx| {
        let target = target(grid.result(), &["id"]);
        grid.set_edit(Some(target), None, None, cx)
    });
    assert!(!m.has("grid-badge-readonly"));
}

#[gpui_kit::test]
fn new_result_discards_pending_edits(cx: &mut TestAppContext) {
    let mut m = table_data(cx);
    m.grid(|grid, _, cx| {
        grid.update_pending(cx, |pending| pending.set_cell(RowRef::Source(0), 1, json!("z"), &json!("a")))
    });
    assert_eq!(m.read(|grid, _| grid.pending().count()), 1);
    // Applying a WHERE replaces the rows (`dataGridRowsIdentityChanged`): Vue drops the edits.
    m.grid(|grid, _, cx| grid.set_source(editable_source(GridContext::TableData, &["id"]), cx));
    assert_eq!(m.read(|grid, _| grid.pending().count()), 0);
}

/// `items` with `rows` rows (`id` 1.., `name` "n{id}").
fn many_items(rows: usize) -> GridSource {
    let data: Vec<Value> = (1..=rows).map(|id| json!([id, format!("n{id}"), true, null])).collect();
    let result = compact(json!({
        "columns": ["id", "name", "flag", "note"],
        "column_types": ["integer", "text", "boolean", "text"],
        "rows": data,
    }));
    let edit = Some(target(&result, &["id"]));
    GridSource { db_type: Some(DatabaseType::Sqlite), context: GridContext::TableData, edit, ..GridSource::new(result) }
}

/// B2: Vue's canvas grid keeps the editor overlay mounted while its row is scrolled away
/// (`canvasEditingCell`, `DG:6943-6957`): a scroll neither commits nor drops the edit, the editor
/// keeps the focus, and Escape / Enter still cancel / commit once it is back.
#[gpui_kit::test]
fn edit_survives_scrolling_its_row_out_of_view(cx: &mut TestAppContext) {
    let mut m = mount(cx, many_items(300), false);
    m.click_cell(0, 1, Modifiers::none());
    m.cx.simulate_keystrokes("enter");
    m.settle();
    assert_eq!(m.editing(), Some((RowRef::Source(0), 1)));
    m.type_text("kept");
    let focused = |m: &mut Mounted| {
        let editor = m.read(|grid, _| grid.editor().cloned()).expect("the editor");
        m.cx.update(|window, cx| editor.focus_handle(cx).is_focused(window) && window.focused(cx).is_some())
    };
    let editor_text = |m: &mut Mounted| m.read(|grid, cx| grid.editor().map(|editor| editor.text(cx)));

    m.grid(|grid, _, cx| grid.scroll_to_row(200, cx));
    m.settle();
    assert!(!m.has("grid-td-0-1"), "row 0 is out of view");
    assert!(!m.has("grid-editor"));
    assert!(m.has("grid-editor-kept"), "the editor stays in the frame");
    assert_eq!(m.editing(), Some((RowRef::Source(0), 1)), "the scroll did not commit");
    assert_eq!(m.read(|grid, _| grid.pending().count()), 0);
    assert!(focused(&mut m), "the editor keeps the focus");
    assert_eq!(editor_text(&mut m).as_deref(), Some("kept"));

    m.grid(|grid, _, cx| grid.scroll_to_row(0, cx));
    m.settle();
    assert!(m.has("grid-editor"));
    assert!(!m.has("grid-editor-kept"), "never two copies");
    assert!(focused(&mut m));
    assert_eq!(editor_text(&mut m).as_deref(), Some("kept"));
    m.cx.simulate_keystrokes("escape");
    m.settle();
    assert_eq!(m.editing(), None);
    assert_eq!(m.text(0, 1), "n1", "Escape keeps the value");
    assert_eq!(m.read(|grid, _| grid.pending().count()), 0);

    // Escape while the row is away cancels too (the keys reach the kept editor).
    m.cx.simulate_keystrokes("enter");
    m.settle();
    m.type_text("away");
    m.grid(|grid, _, cx| grid.scroll_to_row(200, cx));
    m.settle();
    m.cx.simulate_keystrokes("escape");
    m.settle();
    assert_eq!(m.editing(), None);
    assert_eq!(m.read(|grid, _| grid.pending().count()), 0);

    // Enter after the round trip commits as before.
    m.grid(|grid, _, cx| grid.scroll_to_row(0, cx));
    m.settle();
    m.click_cell(0, 1, Modifiers::none());
    m.cx.simulate_keystrokes("enter");
    m.settle();
    m.type_text("changed");
    m.grid(|grid, _, cx| grid.scroll_to_row(200, cx));
    m.settle();
    m.grid(|grid, _, cx| grid.scroll_to_row(0, cx));
    m.settle();
    m.cx.simulate_keystrokes("enter");
    m.settle();
    assert_eq!(m.editing(), None);
    assert_eq!(m.text(0, 1), "changed");
    assert!(m.read(|grid, _| grid.pending().is_dirty(RowRef::Source(0), 1)));
}

#[gpui_kit::test]
fn pending_paint_does_not_copy_rows(cx: &mut TestAppContext) {
    let result = items();
    let edit = Some(target(&result, &["id"]));
    let source = GridSource { edit, context: GridContext::TableData, ..GridSource::new(result.clone()) };
    let mut m = mount(cx, source, false);
    m.grid(|grid, _, cx| {
        grid.update_pending(cx, |pending| pending.set_cell(RowRef::Source(3), 1, json!("w"), &json!("d")))
    });
    assert_eq!(Arc::strong_count(&result), 2, "the test and the grid");
    assert_eq!(m.read(|grid, _| grid.pending().status(RowRef::Source(3))), RowStatus::Edited);
}

// ---------------------------------------------------------------- P2.6 Task 7: row actions

mod row_actions {
    use dbx_core::models::connection::DatabaseType;

    use super::*;
    use crate::grid::edit::row_actions::InsertPosition;
    use crate::settings::editor::{EditorSettingsView, Platform};

    fn select_row(m: &mut Mounted, row: usize) {
        m.grid(|grid, _, cx| grid.update_selection(cx, |selection| selection.click_row(row, Mods::default())));
    }

    fn set_settings(m: &mut Mounted, stored: Value) {
        m.cx.update(|_, cx| cx.set_global(EditorSettingsView::from_stored(Some(&stored), Platform::current())));
        m.settle();
    }

    /// `items` whose `id` is an auto-increment key (a clone must clear it).
    fn auto_increment_meta() -> Arc<TableMeta> {
        let mut meta = (*items_meta(&["id"])).clone();
        meta.columns[0].extra = Some("auto_increment".into());
        Arc::new(meta)
    }

    fn target_with(meta: Arc<TableMeta>, sources: Option<Vec<Option<String>>>) -> EditTarget {
        let result = items();
        EditTarget::new(meta, Some(DatabaseType::Sqlite), None, None, "c1".into(), &result.columns, sources, true, true)
    }

    fn mount_with(cx: &mut TestAppContext, target: EditTarget) -> Mounted {
        let source = GridSource {
            db_type: Some(DatabaseType::Sqlite),
            context: GridContext::TableData,
            edit: Some(target),
            ..GridSource::new(items())
        };
        mount(cx, source, false)
    }

    fn clipboard(m: &mut Mounted) -> Option<String> {
        m.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
    }

    fn dirty(m: &mut Mounted, row: u32, col: usize) -> Option<Value> {
        m.read(|grid, _| grid.pending().value(RowRef::Source(row), col).cloned())
    }

    #[gpui_kit::test]
    fn add_row_at_end_scrolls_into_view(cx: &mut TestAppContext) {
        let mut m = table_data(cx);
        assert!(m.read(|grid, _| grid.can_insert_rows()));
        m.grid(|grid, window, cx| assert!(grid.add_row(window, cx)));
        assert_eq!(m.read(|grid, _| grid.pending().new_rows().len()), 1);
        let (row, display) = m.read(|grid, _| {
            let row = grid.pending().new_row_ref(0).expect("a new row");
            (row, grid.display_index_of(row))
        });
        assert_eq!(display, Some(4), "no row selected: the end of the data");
        // The new row opens for editing on the first shown column (`startEdit(newRowId, initialEditColumn)`).
        assert_eq!(m.editing(), Some((row, 0)));
        assert!(m.has("grid-rownum-4"), "the new row is in the viewport");
    }

    #[gpui_kit::test]
    fn insert_above_below_needs_one_row(cx: &mut TestAppContext) {
        let mut m = table_data(cx);
        assert!(!m.read(|grid, _| grid.can_place_insert_at_selection()));
        select_row(&mut m, 1);
        assert!(m.read(|grid, _| grid.can_place_insert_at_selection()));
        m.grid(|grid, window, cx| grid.insert_rows(1, InsertPosition::Above, window, cx));
        // The new row sits above row 1 and the selection stays on that row, now at display 2.
        assert!(matches!(m.read(|grid, _| grid.row_ref_at(1)), Some(RowRef::New(_))));
        assert_eq!(m.read(|grid, _| grid.display_index_of(RowRef::Source(1))), Some(2));
        assert_eq!(m.read(|grid, _| grid.selection().selected_rows().iter().copied().collect::<Vec<_>>()), vec![2]);
        // Two rows selected: above / below mean nothing, the rows go to the end.
        m.cx.simulate_keystrokes("escape");
        m.settle();
        m.grid(|grid, _, cx| grid.update_selection(cx, |selection| selection.click_row(0, Mods::default())));
        m.grid(|grid, _, cx| grid.update_selection(cx, |selection| selection.click_row(3, Mods::SHIFT)));
        assert!(!m.read(|grid, _| grid.can_place_insert_at_selection()));
        m.grid(|grid, window, cx| grid.insert_rows(1, InsertPosition::Below, window, cx));
        let last = m.read(|grid, _| grid.display_rows() - 1);
        assert!(matches!(m.read(|grid, _| grid.row_ref_at(last)), Some(RowRef::New(_))));
    }

    #[gpui_kit::test]
    fn delete_confirm_follows_setting(cx: &mut TestAppContext) {
        let mut m = table_data(cx);
        // `confirmDangerousSqlExecution` is on by default: the rows wait for the dialog.
        m.grid(|grid, _, cx| grid.request_delete_rows(vec![RowRef::Source(0)], cx));
        assert!(m.read(|grid, _| grid.pending().deleted().is_empty()));
        // Off: staged at once.
        set_settings(&mut m, json!({ "confirmDangerousSqlExecution": false }));
        m.grid(|grid, _, cx| grid.request_delete_rows(vec![RowRef::Source(1)], cx));
        assert!(m.read(|grid, _| grid.pending().is_deleted(1)));
    }

    #[gpui_kit::test]
    fn delete_new_row_removes_existing_strikes(cx: &mut TestAppContext) {
        let mut m = table_data(cx);
        m.grid(|grid, window, cx| {
            grid.add_row(window, cx);
        });
        let new_row = m.read(|grid, _| grid.pending().new_row_ref(0).expect("a new row"));
        m.grid(|grid, _, cx| grid.apply_delete_rows(&[new_row, RowRef::Source(0)], cx));
        assert!(m.read(|grid, _| grid.pending().new_rows().is_empty()), "a pending row is removed outright");
        assert!(m.read(|grid, _| grid.pending().is_deleted(0)), "a loaded row is staged");
        assert_eq!(m.read(|grid, _| grid.pending().status(RowRef::Source(0))), RowStatus::Deleted);
        assert_eq!(m.editing(), None, "the editor on the removed row closes");
    }

    /// Review A3: the confirm stages the rows only while the grid shows the result they were
    /// picked from; after a reload / page change (a new `Arc`) it stages nothing, as Vue drops
    /// pending changes on replaced rows (`UE:2031-2046`).
    #[gpui_kit::test]
    fn delete_confirm_after_rows_replaced_stages_nothing(cx: &mut TestAppContext) {
        let mut m = table_data(cx);
        let shown = m.read(|grid, _| Arc::downgrade(grid.result()));
        m.grid(|grid, _, cx| grid.set_source(editable_source(GridContext::TableData, &["id"]), cx));
        let applied = m.grid(|grid, _, cx| grid.confirm_delete_rows(&shown, &[RowRef::Source(1)], cx));
        assert!(!applied, "the dialog answered for rows that are gone");
        assert!(m.read(|grid, _| grid.pending().deleted().is_empty()));
        // Same result: staged by row identity.
        let shown = m.read(|grid, _| Arc::downgrade(grid.result()));
        let applied = m.grid(|grid, _, cx| grid.confirm_delete_rows(&shown, &[RowRef::Source(1)], cx));
        assert!(applied);
        assert!(m.read(|grid, _| grid.pending().is_deleted(1)));
    }

    /// Review A3: `applyDeleteRows` re-checks `canEditExistingRows` at apply time (`UE:1340`):
    /// loaded rows are not staged once existing rows became uneditable; new rows still go.
    #[gpui_kit::test]
    fn delete_apply_rechecks_can_edit_existing_rows(cx: &mut TestAppContext) {
        let mut m = table_data(cx);
        m.grid(|grid, window, cx| {
            grid.add_row(window, cx);
        });
        let new_row = m.read(|grid, _| grid.pending().new_row_ref(0).expect("a new row"));
        m.grid(|grid, _, cx| {
            let mut target = target(grid.result(), &["id"]);
            target.can_edit_existing = false;
            target.can_delete_existing = false;
            grid.set_edit(Some(target), None, None, cx)
        });
        let shown = m.read(|grid, _| Arc::downgrade(grid.result()));
        m.grid(|grid, _, cx| grid.confirm_delete_rows(&shown, &[RowRef::Source(0), new_row], cx));
        assert!(!m.read(|grid, _| grid.pending().is_deleted(0)), "existing rows are no longer editable");
        assert!(m.read(|grid, _| grid.pending().new_rows().is_empty()), "the pending row still goes");
    }

    #[gpui_kit::test]
    fn restore_row(cx: &mut TestAppContext) {
        let mut m = table_data(cx);
        m.grid(|grid, _, cx| grid.apply_delete_rows(&[RowRef::Source(2)], cx));
        assert!(m.read(|grid, _| grid.pending().is_deleted(2)));
        m.grid(|grid, _, cx| grid.restore_rows(vec![RowRef::Source(2)], cx));
        assert!(m.read(|grid, _| grid.pending().deleted().is_empty()));
    }

    #[gpui_kit::test]
    fn clone_mod_d_clears_pk_and_auto_increment(cx: &mut TestAppContext) {
        let result = items();
        let mut m = mount_with(cx, target_with(auto_increment_meta(), None));
        m.click_cell(0, 1, Modifiers::none());
        m.grid(|grid, window, cx| assert!(grid.copy_current_row(window, cx)));
        let (values, source, display) = m.read(|grid, _| {
            let new = grid.pending().new_rows()[0].clone();
            (new.values.clone(), new.source, grid.display_index_of(RowRef::New(new.token)))
        });
        // The auto-increment `id` is cleared; the other cells are the source row's.
        assert_eq!(values, vec![Value::Null, json!("a"), json!(true), Value::Null]);
        assert_eq!(source, Some(0));
        assert_eq!(display, Some(1), "placed below its source row");
        assert_eq!(result.rows.len(), 4, "the loaded rows are untouched");
        // A clone opens its editor on the first column.
        assert!(m.editing().is_some());
    }

    #[gpui_kit::test]
    fn paste_single_value_fills_selection(cx: &mut TestAppContext) {
        let mut m = table_data(cx);
        m.grid(|grid, _, cx| {
            grid.update_selection(cx, |selection| {
                selection.click_cell(CellPos::new(0, 1), Mods::default());
                selection.click_cell(CellPos::new(2, 1), Mods::SHIFT);
                selection.end_drag();
            })
        });
        m.grid(|grid, _, cx| assert!(grid.paste_text("Z", cx)));
        for row in 0..3 {
            assert_eq!(dirty(&mut m, row, 1), Some(json!("Z")), "row {row}");
        }
        assert_eq!(dirty(&mut m, 3, 1), None);
        // One undo step for the whole paste.
        m.grid(|grid, _, cx| assert!(grid.undo(cx)));
        assert_eq!(m.read(|grid, _| grid.pending().count()), 0);
    }

    #[gpui_kit::test]
    fn paste_matrix_clips_to_bounds(cx: &mut TestAppContext) {
        let mut m = table_data(cx);
        m.click_cell(3, 1, Modifiers::none());
        // Two rows of three cells at the last row, column 1: the second row is dropped. Column 3 already
        // holds "z", so the pasted value differs from it to be dirty.
        m.grid(|grid, _, cx| assert!(grid.paste_text("x\ty\tw\np\tq\tr", cx)));
        assert_eq!(dirty(&mut m, 3, 1), Some(json!("x")));
        assert_eq!(dirty(&mut m, 3, 3), Some(json!("w")));
        assert_eq!(m.read(|grid, _| grid.display_rows()), 4, "no row is added");
        assert_eq!(m.read(|grid, _| grid.pending().dirty_row_count()), 1);
    }

    #[gpui_kit::test]
    fn paste_skips_readonly_cells(cx: &mut TestAppContext) {
        // `flag` has no source column: it cannot be edited (`canEditColumn`).
        let sources = vec![Some("id".to_owned()), Some("name".to_owned()), None, Some("note".to_owned())];
        let mut m = mount_with(cx, target_with(items_meta(&["id"]), Some(sources)));
        m.click_cell(0, 1, Modifiers::none());
        m.grid(|grid, _, cx| assert!(grid.paste_text("a2\tb2\tc2", cx)));
        assert_eq!(dirty(&mut m, 0, 1), Some(json!("a2")));
        assert_eq!(dirty(&mut m, 0, 2), None, "the read-only cell is skipped");
        assert_eq!(dirty(&mut m, 0, 3), Some(json!("c2")), "and the paste goes on");
    }

    #[gpui_kit::test]
    fn paste_into_blank_new_row_appends_rows(cx: &mut TestAppContext) {
        let mut m = table_data(cx);
        m.grid(|grid, window, cx| {
            grid.add_row(window, cx);
        });
        m.cx.simulate_keystrokes("escape");
        m.settle();
        // The new row's number selects it and makes it the batch target (`batchAppendPasteRowId`).
        let center = m.bounds("grid-rownum-4").center();
        m.cx.simulate_click(center, Modifiers::none());
        m.settle();
        m.grid(|grid, _, cx| assert!(grid.paste_text("1\tA\n2\tB\n3\tC", cx)));
        let values: Vec<Value> =
            m.read(|grid, _| grid.pending().new_rows().iter().map(|row| row.values[1].clone()).collect());
        assert_eq!(values, vec![json!("A"), json!("B"), json!("C")], "the blank row is reused, two more are added");
        assert_eq!(m.read(|grid, _| grid.pending().new_rows()[0].values[0].clone()), json!(1));
        // Not blank any more: a second batch paste is refused.
        m.grid(|grid, _, cx| assert!(!grid.paste_text("9\tz\n8\ty", cx)));
        assert_eq!(m.read(|grid, _| grid.pending().new_rows().len()), 3);
    }

    #[gpui_kit::test]
    fn edited_cell_copies_edited_value(cx: &mut TestAppContext) {
        let mut m = table_data(cx);
        m.grid(|grid, _, cx| {
            grid.update_pending(cx, |pending| pending.set_cell(RowRef::Source(0), 1, json!("zz"), &json!("a")))
        });
        m.click_cell(0, 1, Modifiers::none());
        m.cx.simulate_keystrokes("cmd-c");
        m.settle();
        assert_eq!(clipboard(&mut m).as_deref(), Some("zz"), "Vue copies `item.data`, the edited value");
        // The rows are untouched.
        assert_eq!(m.read(|grid, _| grid.result().rows.value(0, 1)), Some(json!("a")));
    }

    #[gpui_kit::test]
    fn pending_new_row_copies_with_its_values(cx: &mut TestAppContext) {
        let mut m = table_data(cx);
        m.grid(|grid, window, cx| {
            grid.add_row(window, cx);
        });
        m.cx.simulate_keystrokes("escape");
        m.settle();
        let new_row = m.read(|grid, _| grid.pending().new_row_ref(0).expect("a new row"));
        m.grid(|grid, _, cx| {
            grid.update_pending(cx, |pending| pending.set_cell(new_row, 1, json!("fresh"), &Value::Null))
        });
        m.click_cell(4, 1, Modifiers::none());
        m.cx.simulate_keystrokes("cmd-c");
        m.settle();
        assert_eq!(clipboard(&mut m).as_deref(), Some("fresh"));
    }

    #[gpui_kit::test]
    fn selection_summary_reads_edited_numbers(cx: &mut TestAppContext) {
        let mut m = table_data(cx);
        m.grid(|grid, _, cx| {
            grid.update_pending(cx, |pending| pending.set_cell(RowRef::Source(0), 0, json!(41), &json!(1)))
        });
        m.grid(|grid, _, cx| {
            grid.update_selection(cx, |selection| {
                selection.click_cell(CellPos::new(0, 0), Mods::default());
                selection.click_cell(CellPos::new(1, 0), Mods::SHIFT);
                selection.end_drag();
            })
        });
        let summary = m.read(|grid, cx| grid.selection_summary(cx)).expect("a summary");
        assert_eq!(summary.summary.sum, 43.0, "41 (edited) + 2");
    }

    #[gpui_kit::test]
    fn search_reads_edited_values_in_highlight_mode(cx: &mut TestAppContext) {
        let mut m = table_data(cx);
        set_settings(&mut m, json!({ "dataGridSearchMode": "highlight" }));
        m.grid(|grid, _, cx| {
            grid.update_pending(cx, |pending| pending.set_cell(RowRef::Source(2), 1, json!("zzz"), &json!("c")))
        });
        m.grid(|grid, window, cx| grid.set_search_text("zzz", window, cx));
        m.cx.executor().advance_clock(super::super::search::SEARCH_DEBOUNCE * 2);
        m.settle();
        assert_eq!(m.read(|grid, _| grid.search_match_count()), 1);
        // The match follows a pending row inserted above it: it is a display row of the merged view.
        select_row(&mut m, 2);
        m.grid(|grid, window, cx| grid.insert_rows(1, InsertPosition::Above, window, cx));
        m.cx.executor().advance_clock(super::super::search::SEARCH_DEBOUNCE * 2);
        m.settle();
        assert_eq!(m.read(|grid, _| grid.search_match_count()), 1);
        assert_eq!(m.read(|grid, _| grid.display_index_of(RowRef::Source(2))), Some(3));
    }

    #[gpui_kit::test]
    fn split_button_metrics(cx: &mut TestAppContext) {
        let mut m = table_data(cx);
        // `flex h-5 ... rounded-md border`: 20 px high; the chevron is `h-5 w-5`.
        let group = m.bounds("grid-add-row-group");
        let chevron = m.bounds("grid-add-row-menu");
        assert_eq!(group.size.height, px(20.));
        assert_eq!((chevron.size.width, chevron.size.height), (px(20.), px(20.)));
        assert!(m.has("grid-add-row"));
        // Delete Row shows for an editable table, disabled until a row is selected.
        assert!(m.has("grid-delete-row"));
        assert!(m.read(|grid, _| grid.delete_toolbar().1), "disabled without a target row");
    }

    // ---- B6: the row selection follows its rows (`selectedRowIds`, `useDataGridSelection.ts:73`) ----

    fn selected(m: &mut Mounted) -> Vec<usize> {
        m.read(|grid, _| grid.selection().selected_rows().iter().copied().collect())
    }

    fn selected_refs(m: &mut Mounted) -> Vec<RowRef> {
        m.read(|grid, _| grid.selected_row_refs().unwrap_or_default())
    }

    fn close_editor(m: &mut Mounted) {
        m.grid(|grid, _, cx| grid.cancel_edit(cx));
    }

    #[gpui_kit::test]
    fn row_selection_follows_rows_across_undo_redo_of_insert(cx: &mut TestAppContext) {
        let mut m = table_data(cx);
        select_row(&mut m, 2);
        m.grid(|grid, window, cx| grid.insert_rows(1, InsertPosition::Above, window, cx));
        close_editor(&mut m);
        assert_eq!(selected(&mut m), vec![3]);
        assert_eq!(selected_refs(&mut m), vec![RowRef::Source(2)]);
        // Undo removes the new row above: the selection moves back up with its row.
        m.grid(|grid, _, cx| assert!(grid.undo(cx)));
        assert_eq!(selected(&mut m), vec![2]);
        assert_eq!(selected_refs(&mut m), vec![RowRef::Source(2)]);
        m.grid(|grid, _, cx| assert!(grid.redo(cx)));
        assert_eq!(selected(&mut m), vec![3]);
        assert_eq!(selected_refs(&mut m), vec![RowRef::Source(2)]);
    }

    #[gpui_kit::test]
    fn row_selection_follows_rows_across_undo_redo_of_clone(cx: &mut TestAppContext) {
        let mut m = table_data(cx);
        select_row(&mut m, 0);
        m.grid(|grid, _, cx| grid.update_selection(cx, |selection| selection.click_row(3, Mods::CMD)));
        m.grid(|grid, window, cx| grid.clone_rows(vec![RowRef::Source(0)], window, cx));
        close_editor(&mut m);
        let follows = |m: &mut Mounted| {
            let refs = selected_refs(m);
            assert_eq!(refs, vec![RowRef::Source(0), RowRef::Source(3)], "the picked rows stay selected");
            let at: Vec<usize> = m.read(|grid, _| refs.iter().filter_map(|row| grid.display_index_of(*row)).collect());
            assert_eq!(selected(m), at);
        };
        follows(&mut m);
        m.grid(|grid, _, cx| assert!(grid.undo(cx)));
        assert_eq!(m.read(|grid, _| grid.pending().new_rows().len()), 0);
        follows(&mut m);
        m.grid(|grid, _, cx| assert!(grid.redo(cx)));
        assert_eq!(m.read(|grid, _| grid.pending().new_rows().len()), 1);
        follows(&mut m);
    }

    #[gpui_kit::test]
    fn row_selection_follows_rows_when_a_new_row_is_deleted(cx: &mut TestAppContext) {
        let mut m = table_data(cx);
        select_row(&mut m, 1);
        m.grid(|grid, window, cx| grid.insert_rows(1, InsertPosition::Above, window, cx));
        close_editor(&mut m);
        let new_row = m.read(|grid, _| grid.row_ref_at(1)).expect("the new row");
        assert!(matches!(new_row, RowRef::New(_)));
        select_row(&mut m, 3);
        assert_eq!(selected_refs(&mut m), vec![RowRef::Source(2)]);
        m.grid(|grid, _, cx| grid.apply_delete_rows(&[new_row], cx));
        assert_eq!(m.read(|grid, _| grid.row_ref_at(1)), Some(RowRef::Source(1)));
        assert_eq!(selected(&mut m), vec![2]);
        assert_eq!(selected_refs(&mut m), vec![RowRef::Source(2)]);
    }

    #[gpui_kit::test]
    fn row_selection_follows_rows_across_the_status_filter(cx: &mut TestAppContext) {
        use crate::grid::edit::pending::RowStatusFilter;
        let mut m = table_data(cx);
        m.grid(|grid, _, cx| {
            grid.update_pending(cx, |pending| pending.set_cell(RowRef::Source(3), 1, json!("z"), &json!("d")))
        });
        select_row(&mut m, 3);
        m.grid(|grid, _, cx| grid.set_row_status_filter(RowStatusFilter::Edited, cx));
        assert_eq!(m.read(|grid, _| grid.display_rows()), 1);
        assert_eq!(selected(&mut m), vec![0], "the edited row is the only one shown");
        assert_eq!(selected_refs(&mut m), vec![RowRef::Source(3)]);
        m.grid(|grid, _, cx| grid.set_row_status_filter(RowStatusFilter::All, cx));
        assert_eq!(selected(&mut m), vec![3]);
        // A row the filter hides drops out of the selection (parity-gaps "Row selection of hidden rows").
        select_row(&mut m, 0);
        m.grid(|grid, _, cx| grid.set_row_status_filter(RowStatusFilter::Edited, cx));
        assert!(selected(&mut m).is_empty());
    }

    #[gpui_kit::test]
    fn row_selection_follows_rows_across_local_filters(cx: &mut TestAppContext) {
        let mut m = table_data(cx);
        select_row(&mut m, 2);
        m.grid(|grid, _, cx| grid.update_selection(cx, |selection| selection.click_row(3, Mods::CMD)));
        assert_eq!(selected_refs(&mut m), vec![RowRef::Source(2), RowRef::Source(3)]);
        // Keep only "c" and "d" in `name`: they become display rows 0 and 1.
        m.grid(|grid, window, cx| {
            grid.open_local_filter(1, false, Bounds::default(), window, cx);
            grid.toggle_all_local_filter_options(cx);
            grid.toggle_local_filter_value("str:c", cx);
            grid.toggle_local_filter_value("str:d", cx);
            grid.apply_local_filter(cx);
        });
        assert_eq!(m.read(|grid, _| grid.display_rows()), 2);
        assert_eq!(selected(&mut m), vec![0, 1]);
        assert_eq!(selected_refs(&mut m), vec![RowRef::Source(2), RowRef::Source(3)]);
        // Clearing the filter shows every row again; the selection stays on the same two rows.
        m.grid(|grid, _, cx| grid.clear_local_filter(None, false, cx));
        assert_eq!(selected(&mut m), vec![2, 3]);
    }
}
