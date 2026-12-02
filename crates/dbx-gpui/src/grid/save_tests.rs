//! Tests of the save actions in the grid (P2.6 Task 6): Commit / Save labels by capability, the
//! pending count badge, the disabled states, Rollback vs Discard, Refresh in a transaction, the SQL
//! preview panel and the row-status filter. Written, not run (the owner's rule); the checkpoint
//! run covers them.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use dbx_core::db::ColumnInfo;
use dbx_core::models::connection::DatabaseType;
use gpui_kit::{
    div, prelude::*, px, size, Context, Entity, IntoElement, Modifiers, Render, TestAppContext, VisualTestContext,
    Window,
};
use serde_json::{json, Value};

use super::edit::pending::{RowRef, RowStatusFilter};
use super::edit::save_options::SaveActionMode;
use super::edit::EditTarget;
use super::*;
use crate::table_data::TableMeta;

/// A dialect without a grid transaction (`DATABASE_CAPABILITY_OVERRIDES`: ClickHouse
/// `transaction: false`): Save / Discard.
const NO_TRANSACTION: DatabaseType = DatabaseType::ClickHouse;

fn compact(value: Value) -> Arc<CompactResult> {
    let mut value = value;
    value["affected_rows"] = json!(0);
    value["execution_time_ms"] = json!(1);
    let result: dbx_core::db::QueryResult = serde_json::from_value(value).expect("result");
    Arc::new(CompactResult::from(result))
}

fn column(name: &str, data_type: &str, primary: bool) -> ColumnInfo {
    serde_json::from_value(json!({
        "name": name, "data_type": data_type, "is_nullable": !primary, "column_default": null,
        "is_primary_key": primary, "extra": null, "comment": null, "numeric_precision": null,
        "numeric_scale": null, "character_maximum_length": null,
    }))
    .expect("column")
}

fn items() -> Arc<CompactResult> {
    compact(json!({
        "columns": ["id", "name"],
        "column_types": ["integer", "text"],
        "rows": [[1, "a"], [2, "b"], [3, "c"], [4, "d"]],
    }))
}

fn source(db: DatabaseType) -> GridSource {
    let result = items();
    let meta = Arc::new(TableMeta {
        catalog: None,
        database: "main".into(),
        schema: None,
        table_name: "items".into(),
        table_type: "TABLE".into(),
        columns: vec![column("id", "integer", true), column("name", "text", false)],
        indexes: Vec::new(),
        primary_keys: vec!["id".into()],
    });
    let edit = Some(EditTarget::new(meta, Some(db), None, None, "c1".into(), &result.columns, None, true, true));
    GridSource { db_type: Some(db), context: GridContext::TableData, edit, ..GridSource::new(result) }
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
    fn has(&mut self, selector: &str) -> bool {
        let owned = selector.to_string();
        self.cx.debug_bounds(Box::leak(owned.into_boxed_str())).is_some()
    }

    fn click(&mut self, selector: &str) {
        let owned = selector.to_string();
        let bounds = self.cx.debug_bounds(Box::leak(owned.into_boxed_str())).unwrap_or_else(|| panic!("no {selector}"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.cx.run_until_parked();
    }

    fn grid<R>(&mut self, f: impl FnOnce(&mut DataGrid, &mut Context<DataGrid>) -> R) -> R {
        let grid = self.grid.clone();
        let out = self.cx.update(|_, cx| grid.update(cx, f));
        self.cx.run_until_parked();
        out
    }

    fn read<R>(&mut self, f: impl FnOnce(&DataGrid) -> R) -> R {
        let grid = self.grid.clone();
        self.cx.update(|_, cx| f(grid.read(cx)))
    }

    fn edit(&mut self, row: u32, value: &str) {
        let value = value.to_string();
        self.grid(move |grid, cx| {
            grid.update_pending(cx, |pending| pending.set_cell(RowRef::Source(row), 1, json!(value), &json!("orig")))
        });
    }

    fn reloads(&self) -> usize {
        self.events.borrow().iter().filter(|event| matches!(event, DataGridEvent::Reload { .. })).count()
    }

    /// Waits for the runtime (the preview's preparation) and the debounce timer.
    fn wait(&mut self, mut done: impl FnMut(&mut Self) -> bool) {
        for _ in 0..500 {
            self.cx.executor().advance_clock(Duration::from_millis(100));
            self.cx.run_until_parked();
            if done(self) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out");
    }
}

fn mount(cx: &mut TestAppContext, db: DatabaseType) -> Mounted {
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(crate::i18n::I18n::new(crate::i18n::Locale::En));
    });
    let events: Rc<RefCell<Vec<DataGridEvent>>> = Rc::default();
    let sink = events.clone();
    let slot: Rc<RefCell<Option<Entity<DataGrid>>>> = Rc::default();
    let out = slot.clone();
    let source = source(db);
    let window = cx.add_window(move |window, cx| {
        let grid = cx.new(|cx| DataGrid::new(source, window, cx));
        cx.subscribe(&grid, move |_, _, event: &DataGridEvent, _| sink.borrow_mut().push(event.clone())).detach();
        *out.borrow_mut() = Some(grid.clone());
        let host = cx.new(|_| Host(grid));
        gpui_kit::component::Root::new(host, window, cx)
    });
    let grid = slot.borrow_mut().take().expect("grid");
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1200.), px(600.)));
    cx.run_until_parked();
    Mounted { grid, cx, events }
}

/// `dataGridSaveActionMode`: Commit / Rollback where the grid supports a transaction (Postgres,
/// SQLite), Save / Discard elsewhere (ClickHouse, `transaction: false`); both groups show for an
/// editable grid with a target.
#[gpui_kit::test]
fn labels_commit_vs_save_by_capability(cx: &mut TestAppContext) {
    for db in [DatabaseType::Postgres, DatabaseType::Sqlite] {
        let mut m = mount(cx, db);
        assert_eq!(m.read(|grid| grid.save_action_mode()), SaveActionMode::Commit);
        assert!(m.has("grid-save") && m.has("grid-rollback"));
    }
    assert_eq!(SaveActionMode::Commit.label_key(), "grid.commit");
    assert_eq!(SaveActionMode::Commit.secondary_action_key(), "grid.rollback");

    let mut m = mount(cx, NO_TRANSACTION);
    assert_eq!(m.read(|grid| grid.save_action_mode()), SaveActionMode::Save);
    assert!(m.has("grid-save") && m.has("grid-rollback"));
    assert_eq!(SaveActionMode::Save.secondary_action_key(), "grid.discard");
}

/// The count badge replaces the Save icon while changes are pending (`DGT:278-289`).
#[gpui_kit::test]
fn save_button_count_badge(cx: &mut TestAppContext) {
    let mut m = mount(cx, DatabaseType::Postgres);
    assert!(!m.has("grid-save-count"));
    m.edit(0, "x");
    m.edit(2, "y");
    assert!(m.has("grid-save-count"));
    assert_eq!(m.read(|grid| grid.pending().count()), 2);
}

/// Save and Rollback are disabled without changes, and Preview is not shown (`DG:4268`, `:4292`).
#[gpui_kit::test]
fn buttons_disabled_without_pending(cx: &mut TestAppContext) {
    let mut m = mount(cx, DatabaseType::Postgres);
    assert_eq!(m.read(|grid| grid.save_toolbar_state()), (true, true));
    assert!(!m.has("grid-preview"));
    m.click("grid-rollback");
    m.click("grid-save");
    assert_eq!(m.reloads(), 0);
    assert!(!m.read(|grid| grid.is_saving()));
    m.edit(0, "x");
    assert_eq!(m.read(|grid| grid.save_toolbar_state()), (true, false));
    assert!(m.has("grid-preview"));
}

/// Rollback (transaction) discards and reloads the page; Discard only clears (`DG:4304-4309`).
#[gpui_kit::test]
fn rollback_reloads_discard_does_not(cx: &mut TestAppContext) {
    let mut m = mount(cx, DatabaseType::Postgres);
    m.edit(0, "x");
    m.click("grid-rollback");
    assert_eq!(m.read(|grid| grid.pending().count()), 0);
    assert_eq!(m.reloads(), 1);

    let mut m = mount(cx, NO_TRANSACTION);
    m.edit(0, "x");
    m.click("grid-rollback");
    assert_eq!(m.read(|grid| grid.pending().count()), 0);
    assert_eq!(m.reloads(), 0);
}

/// Refresh with an open grid transaction discards first (`DG:4103-4105`).
#[gpui_kit::test]
fn refresh_discards_in_a_transaction(cx: &mut TestAppContext) {
    let mut m = mount(cx, DatabaseType::Postgres);
    m.edit(1, "x");
    assert!(m.read(|grid| grid.transaction_active()));
    m.grid(|grid, cx| grid.refresh(cx));
    assert_eq!(m.read(|grid| grid.pending().count()), 0);
    assert_eq!(m.reloads(), 1);
}

/// The save banner shows the message, Dismiss closes it, and the next edit clears it
/// (`touchPendingChanges`).
#[gpui_kit::test]
fn save_error_banner_dismiss_and_clear(cx: &mut TestAppContext) {
    let mut m = mount(cx, DatabaseType::Postgres);
    m.edit(0, "x");
    m.grid(|grid, cx| grid.set_save_error_message(Some("boom".into()), cx));
    assert!(m.has("grid-save-error") && m.has("grid-save-error-message"));
    m.click("grid-save-error-dismiss");
    assert!(!m.has("grid-save-error"));
    m.grid(|grid, cx| grid.set_save_error_message(Some("boom".into()), cx));
    m.edit(1, "y");
    assert_eq!(m.read(|grid| grid.save_error().map(str::to_owned)), None);
    assert_eq!(m.read(|grid| grid.pending().count()), 2);
}

/// Preview opens the panel with the statements; Undo empties it at once (the panel stays), Redo
/// refreshes it after the 500 ms debounce; Hide closes it.
#[gpui_kit::test]
fn preview_undo_redo(cx: &mut TestAppContext) {
    let mut m = mount(cx, DatabaseType::Postgres);
    // Nothing pending: the panel does not open (`openSqlPreview` needs statements).
    m.grid(|grid, cx| grid.open_sql_preview(cx));
    m.wait(|m| !m.read(|grid| grid.preview_loading()));
    assert!(!m.read(|grid| grid.preview_open()));

    m.edit(0, "renamed");
    m.click("grid-preview");
    m.wait(|m| m.read(|grid| grid.preview_open() && !grid.preview_loading()));
    let sql = m.read(|grid| grid.preview_sql().to_owned());
    assert!(sql.starts_with("UPDATE") && sql.contains("renamed"), "{sql}");
    assert!(m.has("grid-sql-preview"));

    m.click("grid-sql-preview-undo");
    assert_eq!(m.read(|grid| grid.pending().count()), 0);
    assert!(m.read(|grid| grid.preview_open() && grid.preview_sql().is_empty()));

    m.click("grid-sql-preview-redo");
    assert_eq!(m.read(|grid| grid.pending().count()), 1);
    m.wait(|m| m.read(|grid| !grid.preview_sql().is_empty() && !grid.preview_loading()));
    assert!(m.read(|grid| grid.preview_sql().contains("renamed")));

    m.click("grid-sql-preview-hide");
    assert!(!m.read(|grid| grid.preview_open()));
    assert!(!m.has("grid-sql-preview"));
}

/// The Format SQL toggle (`SqlPreviewPanel.vue` `toggleFormat`): on formats the statements through
/// the engine, off shows them again, and a new preview text drops the formatted one.
#[gpui_kit::test]
fn sql_preview_format_toggle(cx: &mut TestAppContext) {
    let mut m = mount(cx, DatabaseType::Postgres);
    // Nothing to format: the button is disabled and a click does nothing.
    m.grid(|grid, cx| grid.toggle_preview_format(cx));
    assert!(!m.read(|grid| grid.preview_formatted()));

    m.edit(0, "renamed");
    m.click("grid-preview");
    m.wait(|m| m.read(|grid| grid.preview_open() && !grid.preview_loading()));
    let raw = m.read(|grid| grid.preview_sql().to_owned());
    assert_eq!(m.read(|grid| grid.preview_display_sql().to_owned()), raw);

    m.click("grid-sql-preview-format");
    m.wait(|m| m.read(|grid| grid.preview_formatted()));
    let shown = m.read(|grid| grid.preview_display_sql().to_owned());
    assert_ne!(shown, raw, "formatSqlText breaks the statement into lines");
    assert!(shown.contains('\n') && shown.starts_with("UPDATE"), "{shown}");
    assert_eq!(m.read(|grid| grid.preview_sql().to_owned()), raw, "the statements themselves are untouched");

    // Off again.
    m.click("grid-sql-preview-format");
    assert!(!m.read(|grid| grid.preview_formatted()));
    assert_eq!(m.read(|grid| grid.preview_display_sql().to_owned()), raw);

    // A changed preview text drops the formatted text (`props.sql` watch).
    m.click("grid-sql-preview-format");
    m.wait(|m| m.read(|grid| grid.preview_formatted()));
    m.click("grid-sql-preview-undo");
    assert!(!m.read(|grid| grid.preview_formatted()));
}

/// The status filter shows the rows of the chosen kind (`matchesRowStatusFilter`).
#[gpui_kit::test]
fn status_filter_rows(cx: &mut TestAppContext) {
    let mut m = mount(cx, DatabaseType::Postgres);
    assert!(m.has("grid-status-filter"));
    m.edit(0, "x");
    m.grid(|grid, cx| grid.update_pending(cx, |pending| pending.delete_rows(&[RowRef::Source(2)])));
    let rows = |m: &mut Mounted, filter| {
        m.grid(move |grid, cx| grid.set_row_status_filter(filter, cx));
        m.read(|grid| grid.display_rows())
    };
    assert_eq!(rows(&mut m, RowStatusFilter::Edited), 1);
    assert_eq!(rows(&mut m, RowStatusFilter::Deleted), 1);
    assert_eq!(rows(&mut m, RowStatusFilter::Changed), 2);
    assert_eq!(rows(&mut m, RowStatusFilter::New), 0);
    assert_eq!(rows(&mut m, RowStatusFilter::All), 4);
    // The menu lists Vue's five options.
    m.click("grid-status-filter");
    for value in ["all", "changed", "edited", "new", "deleted"] {
        assert!(m.has(&format!("grid-status-filter-{value}")), "{value}");
    }
    m.click("grid-status-filter-deleted");
    assert_eq!(m.read(|grid| grid.row_status_filter()), RowStatusFilter::Deleted);

    // No grid transaction: no filter.
    let mut m = mount(cx, NO_TRANSACTION);
    assert!(m.read(|grid| grid.editable()));
    assert!(!m.has("grid-status-filter"));
}

/// Adding a row resets a filter that would hide it (`rowStatusFilterAfterAddingRow`).
#[gpui_kit::test]
fn status_filter_resets_after_add(cx: &mut TestAppContext) {
    let mut m = mount(cx, DatabaseType::Postgres);
    m.grid(|grid, cx| grid.set_row_status_filter(RowStatusFilter::Edited, cx));
    m.grid(|grid, cx| {
        grid.update_pending(cx, |pending| pending.add_rows(1, None, 2));
        grid.note_rows_added(cx);
    });
    assert_eq!(m.read(|grid| grid.row_status_filter()), RowStatusFilter::All);
    m.grid(|grid, cx| grid.set_row_status_filter(RowStatusFilter::New, cx));
    m.grid(|grid, cx| {
        grid.update_pending(cx, |pending| pending.add_rows(1, None, 2));
        grid.note_rows_added(cx);
    });
    assert_eq!(m.read(|grid| grid.row_status_filter()), RowStatusFilter::New);
    assert_eq!(m.read(|grid| grid.display_rows()), 2);
}
