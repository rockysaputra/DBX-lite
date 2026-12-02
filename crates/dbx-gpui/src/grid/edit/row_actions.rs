//! Row actions of the editable grid (P2.6 Task 7): the Add Row split button and its menu, Delete
//! Row, Clone as New Row, Restore, the row context menu, the Copy submenu's plumbing and paste.
//!
//! Vue: `DataGridToolbar.vue` ("DGT") `:155-192`, `DataGrid.vue` ("DG") `:4134-4258` (add / delete
//! capabilities), `:5437-5453` (`affectedRowIds`), `:7868-8031` (paste), `:8627-8660`
//! (`copyCurrentRow`, `deleteCurrentRow`), `:11142-11470` (the context menu) and
//! `composables/useDataGridEditor.ts` ("UE") `:1100-1440` (`addRows`, `cloneRows`, `applyDeleteRows`,
//! `restoreRows`, `appendPastedRowsToNewRow`).

use crate::workspace::metrics::{ds, ds_px};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::AppContext as _;
use gpui_kit::{point, App, Bounds, Context, KeyDownEvent, Pixels, Subscription, Window};
use serde_json::Value;

use super::clipboard::{plan_paste, Bounds as PasteBounds};
use super::insert_rows_dialog::{InsertRowsDialog, InsertRowsEvent, INSERT_ROWS_DIALOG_WIDTH};
use super::pending::{
    can_delete_grid_row_item, is_blank_value, should_clear_cloned_column, DeleteRowItem, RowRef, RowStatus,
};
use super::placement::{Placement, Position};
use super::save_options::delete_toolbar_state;
use crate::connection_dialog::overlay;
use crate::grid::copy::{self, copy_availability};
use crate::grid::copy_column_names_dialog::{
    CopyColumnNamesDialog, CopyColumnNamesEvent, COPY_COLUMN_NAMES_DIALOG_WIDTH,
};
use crate::grid::data_grid::DataGrid;
use crate::grid::menus::{copy_menu_entry, row_menu, CopyMenuContext, GridMenuAction, GridMenuEntry};
use crate::grid::row_view::RowView;
use crate::grid::selection::{CellPos, Mods, ScrollAlign};
use crate::i18n::{t, t_args};
use crate::settings::editor::EditorSettingsView;
use crate::widgets::danger_confirm::{enqueue_danger_confirm, DangerConfirm, DangerConfirmEvent};
use crate::workspace::title_bar::Toast;

/// `toast(message, 5000)` of the paste errors (`DG:7922`).
const PASTE_ERROR_TOAST: Duration = Duration::from_millis(5_000);
/// `toast(t("grid.pasted"))`, the default duration.
const PASTED_TOAST: Duration = Duration::from_millis(2_000);
/// The Add Row menu's `min-w-52`.
const ADD_ROW_MENU_WIDTH: f32 = 208.;

/// `GridInsertRowPosition`: where Add Row puts the rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InsertPosition {
    Above,
    /// The `insertPosition` default (`DG:976`).
    #[default]
    Below,
    End,
}

impl InsertPosition {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Above => "above",
            Self::Below => "below",
            Self::End => "end",
        }
    }
}

/// The Add Row dropdown (`addRowToolbarCapability.items`, `DG:4212-4237`): Insert Multiple Rows…,
/// then the position radios. Above / Below need exactly one real row selected
/// (`canPlaceInsertAtSelection`); the current position carries the check.
pub fn add_row_menu(position: InsertPosition, can_place_at_selection: bool) -> Vec<GridMenuEntry> {
    let radio = |key: &'static str, at: InsertPosition| {
        GridMenuEntry::new(key, None, GridMenuAction::InsertAt(at))
            .selected(position == at)
            .enabled(at == InsertPosition::End || can_place_at_selection)
    };
    vec![
        GridMenuEntry::new("grid.insertMultipleRows", None, GridMenuAction::InsertMultiple),
        radio("grid.insertPositionAbove", InsertPosition::Above).separated(true),
        radio("grid.insertPositionBelow", InsertPosition::Below),
        radio("grid.insertPositionEnd", InsertPosition::End),
    ]
}

/// `isCopyCurrentRowShortcut` / `isDeleteCurrentRowShortcut`: the configured shortcut `id` (the
/// registry default when the settings are not loaded).
pub(crate) fn shortcut_matches(event: &KeyDownEvent, id: &str, fallback: &str, cx: &App) -> bool {
    use crate::settings::editor::Platform;
    use crate::sidebar::actions::{matches_shortcut, KeyInput};
    let view = cx.try_global::<EditorSettingsView>();
    let shortcut = view.and_then(|view| view.shortcut(id)).unwrap_or_else(|| fallback.to_owned());
    let mac = view.map_or(Platform::current(), |view| view.platform()) == Platform::Mac;
    matches_shortcut(&KeyInput::from_keystroke(&event.keystroke), &shortcut, mac)
}

/// What the row actions keep besides the pending overlay.
#[derive(Default)]
pub struct RowActionState {
    /// `insertPosition` (`DG:976`).
    pub insert_position: InsertPosition,
    /// `contextCell` of the open cell menu (display coordinates).
    pub context_cell: Option<CellPos>,
    /// `batchAppendPasteRowId`: the new row whose row number was clicked last.
    pub paste_row: Option<RowRef>,
    /// The Add Row chevron's bounds from the previous frame (the menu opens under it).
    pub add_row_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// The delete toolbar count, valid for one (selection, overlay) generation.
    pub delete_count: Cell<Option<(u64, u64, usize)>>,
    /// The open dialog's subscription.
    pub dialog: Option<Subscription>,
}

/// The ways a paste into a blank new row can fail (`DataGridAppendPastedRowsResult.reason`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppendPasteError {
    NotEditable,
    InvalidTarget,
    TargetNotEmpty,
    EmptyPaste,
    ReadonlyColumn,
}

impl AppendPasteError {
    /// `batchAppendPasteError` (`DG:7893-7903`).
    pub fn message_key(self) -> &'static str {
        match self {
            Self::NotEditable => "grid.batchAppendPasteNotEditable",
            Self::InvalidTarget => "grid.batchAppendPasteInvalidTarget",
            Self::TargetNotEmpty => "grid.batchAppendPasteTargetNotEmpty",
            Self::EmptyPaste => "grid.batchAppendPasteEmpty",
            Self::ReadonlyColumn => "grid.batchAppendPasteReadonlyColumn",
        }
    }
}

// ---------------------------------------------------------------- queries

impl DataGrid {
    /// `canInsertRows` (`DG:3131`): editable, and the target takes inserts.
    pub fn can_insert_rows(&self) -> bool {
        self.editable() && self.edit_state().target().is_some_and(|target| target.can_insert)
    }

    /// `canDeleteRows` (`DG:3132`).
    pub fn can_delete_rows(&self) -> bool {
        self.edit_state().target().is_some_and(|target| target.can_delete)
    }

    /// `insertPosition`.
    pub fn insert_position(&self) -> InsertPosition {
        self.rows.insert_position
    }

    /// `canPlaceInsertAtSelection` (`DG:4158-4165`): exactly one row is selected.
    pub fn can_place_insert_at_selection(&self) -> bool {
        let selection = self.selection();
        selection.has_row_selection()
            && selection.selected_rows().len() == 1
            && selection.selected_rows().iter().next().is_some_and(|row| *row < self.display_rows())
    }

    /// The row shown at display row `display`.
    pub fn row_ref_at(&self, display: usize) -> Option<RowRef> {
        (display < self.display_rows()).then(|| self.data.row_ref(display))
    }

    /// The display row `row` is shown at.
    pub fn display_index_of(&self, row: RowRef) -> Option<usize> {
        if let Some(map) = &self.data.display_map {
            return map.iter().position(|candidate| *candidate == row);
        }
        let RowRef::Source(index) = row else { return None };
        match &self.data.row_order {
            Some(order) => order.iter().position(|candidate| *candidate == index),
            None => ((index as usize) < self.data.result.rows.len()).then_some(index as usize),
        }
    }

    /// The rows the copy, the search and the summary read: the sort / filter permutation, the
    /// display map and a history-free copy of the pending overlay (changed cells only).
    pub fn row_view(&self) -> RowView {
        let pending = self.pending();
        let overlay = (pending.dirty_row_count() > 0 || !pending.new_rows().is_empty())
            .then(|| std::sync::Arc::new(pending.overlay_copy()));
        RowView { order: self.data.row_order.clone(), map: self.data.display_map.clone(), pending: overlay }
    }

    /// The table the SQL copy formats read (`tableMeta`, `identifierQuote`, `sourceColumns`): the
    /// save target's, else the table the owner named (a read-only data tab: its name and keys).
    pub fn copy_table(&self) -> copy::CopyTable {
        copy::CopyTable { mongo: self.mongo_collection_grid(), ..self.copy_table_base() }
    }

    fn copy_table_base(&self) -> copy::CopyTable {
        if let Some(target) = self.edit_state().target() {
            return copy::CopyTable {
                meta: Some(target.table_meta.to_save_meta()),
                identifier_quote: target.identifier_quote.clone(),
                source_columns: target.source_columns.clone(),
                mongo: false,
            };
        }
        let Some(setup) = self.effective_export_setup() else { return copy::CopyTable::default() };
        let Some(table) = &setup.table else { return copy::CopyTable::default() };
        copy::CopyTable {
            meta: Some(dbx_core::data_grid_sql::DataGridTableMeta {
                catalog: setup.catalog.clone(),
                database: Some(setup.database.clone()).filter(|database| !database.is_empty()),
                schema: table.schema.clone(),
                table_name: table.name.clone(),
                primary_keys: table.primary_keys.clone(),
                columns: None,
            }),
            identifier_quote: setup.identifier_quote.clone(),
            source_columns: None,
            mongo: false,
        }
    }

    /// `affectedRowIds` (`DG:5437-5449`): the selected rows, else the rows of a multi-row range.
    pub fn affected_rows(&self) -> Vec<RowRef> {
        let rows = self.display_rows();
        let selection = self.selection();
        if selection.has_row_selection() && !selection.selected_rows().is_empty() {
            return selection
                .selected_rows()
                .iter()
                .copied()
                .filter(|row| *row < rows)
                .map(|row| self.data.row_ref(row))
                .collect();
        }
        match selection.range() {
            Some(range) if range.start.row != range.end.row => {
                let last = range.end.row.min(rows.saturating_sub(1));
                (range.start.row..=last).filter(|row| *row < rows).map(|row| self.data.row_ref(row)).collect()
            }
            _ => Vec::new(),
        }
    }

    /// `selectedOrCurrentRowIds` (`DG:8627-8634`): the affected rows, else the active cell's row.
    pub fn selected_or_current_rows(&self) -> Vec<RowRef> {
        let affected = self.affected_rows();
        if !affected.is_empty() {
            return affected;
        }
        let Some(active) = self.selection().active() else { return Vec::new() };
        self.row_ref_at(active.row).into_iter().collect()
    }

    /// `targetedRows` (`useDataGridExport.ts:486-497`): the selected rows, a multi-row range, else
    /// the row under the context menu.
    pub fn targeted_rows(&self) -> Vec<RowRef> {
        let affected = self.affected_rows();
        if !affected.is_empty() {
            return affected;
        }
        self.rows.context_cell.and_then(|cell| self.row_ref_at(cell.row)).into_iter().collect()
    }

    /// `contextCell` of the open cell menu.
    pub fn context_cell(&self) -> Option<CellPos> {
        self.rows.context_cell
    }

    /// `canDeleteRowItem` (`DG:4061-4071`).
    pub fn can_delete_row_item(&self, row: RowRef) -> bool {
        let Some(target) = self.edit_state().target() else { return false };
        let status = self.pending().status(row);
        can_delete_grid_row_item(DeleteRowItem {
            editable: self.editable() && target.can_delete,
            is_draft: false,
            is_deleted: status == RowStatus::Deleted,
            is_new: matches!(row, RowRef::New(_)),
            can_edit_existing_rows: self.edit_state().flags().can_edit_existing && target.can_delete_existing,
            is_saving_new_row: false,
        })
    }

    /// `deletableRowIds` (`DG:5451-5453`).
    pub fn deletable_rows(&self, rows: Vec<RowRef>) -> Vec<RowRef> {
        rows.into_iter().filter(|row| self.can_delete_row_item(*row)).collect()
    }

    /// The Delete Row toolbar button: `(visible, disabled, targets)` (`dataGridDeleteRowToolbarState`,
    /// `DG:4240-4249`). The target count is kept per selection / overlay generation, so a big
    /// selection is not walked on every frame.
    pub fn delete_toolbar(&self) -> (bool, bool, usize) {
        let key = (self.selection_generation, self.pending().generation());
        let count = match self.rows.delete_count.get() {
            Some((selection, pending, count)) if (selection, pending) == key => count,
            _ => {
                let count =
                    if self.editable() { self.deletable_rows(self.selected_or_current_rows()).len() } else { 0 };
                self.rows.delete_count.set(Some((key.0, key.1, count)));
                count
            }
        };
        let target = self.edit_state().target();
        let (visible, disabled) = delete_toolbar_state(
            self.editable(),
            self.can_delete_rows(),
            target.is_some_and(|target| target.can_delete_existing),
            count,
            self.is_saving(),
        );
        (visible, disabled, count)
    }

    /// `multiRowCount` (`DG:5280-5285`): the rows a row action reaches.
    fn multi_row_count(&self) -> usize {
        let count = self.selection().multi_row_count();
        count.max(1)
    }

    /// The Copy submenu's inputs, read off the grid (`copySubmenu`, `DG:11224`).
    pub fn copy_menu_context(&self, context_column: bool) -> CopyMenuContext {
        let (enabled, default_enabled) = copy_availability(self);
        let settings = self.settings();
        CopyMenuContext {
            context_column,
            row_count: self.targeted_rows().len(),
            preference: settings.copy_preference.clone(),
            exclude_primary_keys: settings.extractor_options["sql"]["excludePrimaryKeysFromInsert"].as_bool()
                == Some(true),
            default_enabled,
            enabled,
        }
    }

    /// The Copy row of a body-cell menu.
    pub fn copy_menu_row(&self) -> GridMenuEntry {
        copy_menu_entry(&self.copy_menu_context(true))
    }

    /// `createDataGridRowContextMenuItems` for the row under the pointer (`DG:11442-11455`).
    pub fn context_row_menu(&self) -> Vec<GridMenuEntry> {
        let row = self.rows.context_cell.and_then(|cell| self.row_ref_at(cell.row));
        let Some(row) = row else { return Vec::new() };
        let deleted = self.pending().status(row) == RowStatus::Deleted;
        row_menu(
            self.editable(),
            true,
            self.can_insert_rows(),
            deleted,
            self.can_delete_row_item(row),
            self.multi_row_count(),
        )
    }

    /// Whether the row group of the context menu is on (its trailing separator, `CM:172`).
    pub fn context_row_menu_shown(&self) -> bool {
        self.editable() && self.rows.context_cell.and_then(|cell| self.row_ref_at(cell.row)).is_some()
    }
}

// ---------------------------------------------------------------- actions

impl DataGrid {
    /// Runs `f` with the window on the next turn: a context-menu action has none.
    pub(crate) fn in_window(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut DataGrid, &mut Window, &mut Context<DataGrid>) + 'static,
    ) {
        let Some(window) = cx.active_window() else { return };
        let this = cx.entity();
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                this.update(cx, |grid, cx| f(grid, window, cx));
            });
        });
    }

    /// Runs `f` and keeps the row selection on the same rows. Vue selects rows by id, so a pending
    /// row inserted above them does not move the selection; here the selection holds display
    /// positions, which `f` can shift.
    fn keep_row_selection<R>(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Self, &mut Context<Self>) -> R,
    ) -> R {
        let kept: Option<Vec<RowRef>> = self.selection().has_row_selection().then(|| self.affected_rows());
        let out = f(self, cx);
        if let Some(kept) = kept {
            let mut displays: Vec<usize> = kept.iter().filter_map(|row| self.display_index_of(*row)).collect();
            displays.sort_unstable();
            let current: Vec<usize> = self.selection().selected_rows().iter().copied().collect();
            if displays != current {
                self.update_selection(cx, |selection| {
                    selection.clear();
                    for (position, display) in displays.iter().enumerate() {
                        let mods = if position == 0 { Mods::default() } else { Mods::CMD };
                        selection.click_row(*display, mods);
                    }
                    selection.end_drag();
                });
            }
        }
        out
    }

    /// `selectedRowPlacement` (`DG:4167-4178`).
    fn selected_row_placement(&self, position: InsertPosition) -> Option<Placement> {
        if !self.can_place_insert_at_selection() {
            return None;
        }
        let display = *self.selection().selected_rows().iter().next()?;
        let position = match position {
            InsertPosition::Above => Position::Above,
            InsertPosition::Below => Position::Below,
            InsertPosition::End => return None,
        };
        let anchor_id = match self.row_ref_at(display)? {
            RowRef::Source(index) => i64::from(index),
            RowRef::New(token) => -i64::from(token),
        };
        Some(Placement { anchor_id, position })
    }

    /// Scrolls the new row into view and, when asked, opens its editor on the first shown column
    /// (`nextTick` → `scrollGridRowIntoView` / `startEdit(newRowId, initialEditColumn)`).
    fn show_new_row(&mut self, row: RowRef, edit: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(display) = self.display_index_of(row) else { return };
        self.scroll_cell_into_view(CellPos::new(display, 0), ScrollAlign::Nearest, None, cx);
        if edit {
            self.begin_edit(CellPos::new(display, 0), window, cx);
        }
    }

    /// `insertRows(count, position)` (`DG:4180-4190`): `count` blank pending rows placed by
    /// `position`, the first one scrolled into view and opened for editing.
    pub fn insert_rows(&mut self, count: usize, position: InsertPosition, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_insert_rows() {
            return;
        }
        let placement = self.selected_row_placement(position);
        let columns = self.data.result.columns.len();
        self.note_rows_added(cx);
        let first = self.keep_row_selection(cx, |grid, cx| {
            grid.update_pending(cx, |pending| pending.add_rows(count, placement, columns))
        });
        if let Some(first) = first {
            self.show_new_row(first, true, window, cx);
        }
    }

    /// `addRow` (`DG:4134-4137`): one row at the Add Row menu's position. Toolbar and `Mod+N`.
    pub fn add_row(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.can_insert_rows() {
            return false;
        }
        let position = self.rows.insert_position;
        self.insert_rows(1, position, window, cx);
        true
    }

    /// `handleAddRowMenuSelect` for a position radio.
    pub fn set_insert_position(&mut self, position: InsertPosition, cx: &mut Context<Self>) {
        self.rows.insert_position = position;
        cx.notify();
    }

    /// Opens the Add Row dropdown under its chevron (`DropdownMenuContent align="end" min-w-52`).
    pub fn open_add_row_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entries = add_row_menu(self.rows.insert_position, self.can_place_insert_at_selection());
        let items = crate::grid::menus::to_menu_items(&entries, cx);
        let anchor = self.rows.add_row_bounds.get();
        let position = point(anchor.right() - ds_px(ADD_ROW_MENU_WIDTH, window), anchor.bottom() + ds_px(4., window));
        self.header.menu.update(cx, |menu, cx| menu.open(position, items, window, cx));
    }

    /// The Insert Multiple Rows… dialog (`insertRowsDialogOpen`).
    pub fn open_insert_rows_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (can_place, initial) = (self.can_place_insert_at_selection(), self.rows.insert_position);
        let dialog = cx.new(|cx| InsertRowsDialog::new(can_place, initial, window, cx));
        let focus = dialog.read(cx).focus_handle().clone();
        if !overlay::show_prompt(dialog.clone().into(), ds(INSERT_ROWS_DIALOG_WIDTH), window, cx) {
            return;
        }
        focus.focus(window, cx);
        let count = dialog.read(cx).count_input().clone();
        count.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.rows.dialog =
            Some(cx.subscribe_in(&dialog, window, |this, _, event: &InsertRowsEvent, window, cx| match event {
                InsertRowsEvent::Insert { count, position } => {
                    this.rows.dialog = None;
                    this.insert_rows(*count, *position, window, cx);
                }
                InsertRowsEvent::Cancel => {
                    this.rows.dialog = None;
                    window.focus(&this.focus, cx);
                }
            }));
    }

    /// The columns whose value a clone or a paste must not carry (`clonedColumnClearPredicate`).
    fn cleared_columns(&self) -> Vec<bool> {
        let Some(target) = self.edit_state().target() else { return Vec::new() };
        let db = target.db_type;
        (0..self.data.result.columns.len())
            .map(|col| {
                let name = target
                    .source_columns
                    .as_ref()
                    .and_then(|sources| sources.get(col).cloned().flatten())
                    .or_else(|| self.data.result.columns.get(col).cloned())
                    .unwrap_or_default();
                let info = self.edit_state().table_column(col);
                should_clear_cloned_column(
                    db,
                    &name,
                    info.and_then(|info| info.extra.as_deref()),
                    info.and_then(|info| info.column_default.as_deref()),
                )
            })
            .collect()
    }

    /// `cloneRow` / `cloneRows` (`UE:1292-1331`): the rows' shown values as new pending rows placed
    /// below their sources; the generated columns are cleared. A single clone opens its editor.
    pub fn clone_rows(&mut self, rows: Vec<RowRef>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_insert_rows() || rows.is_empty() {
            return;
        }
        let columns = self.data.result.columns.len();
        let cleared = self.cleared_columns();
        let snapshot: Vec<(RowRef, Vec<Value>)> =
            rows.iter().map(|row| (*row, (0..columns).map(|col| self.current_value(*row, col)).collect())).collect();
        let result = self.data.result.clone();
        let single = rows.len() == 1;
        self.note_rows_added(cx);
        let first = self.keep_row_selection(cx, |grid, cx| {
            grid.update_pending(cx, |pending| {
                pending.clone_rows(
                    &rows,
                    &|row| {
                        snapshot
                            .iter()
                            .find(|(candidate, _)| *candidate == row)
                            .map(|(_, v)| v.clone())
                            .unwrap_or_default()
                    },
                    &cleared,
                    &|index, col| result.rows.value(index as usize, col).unwrap_or(Value::Null),
                )
            })
        });
        if let Some(first) = first {
            self.show_new_row(first, single, window, cx);
        }
    }

    /// `restoreRow` / `restoreRows` (`UE:1403-1424`).
    pub fn restore_rows(&mut self, rows: Vec<RowRef>, cx: &mut Context<Self>) {
        if rows.is_empty() {
            return;
        }
        self.update_pending(cx, |pending| pending.restore_rows(&rows));
    }

    /// `applyDeleteRows` (`UE:1333-1380`): pending rows go, loaded rows are struck. An editor open
    /// on a deleted row closes.
    pub fn apply_delete_rows(&mut self, rows: &[RowRef], cx: &mut Context<Self>) {
        // Re-checked at apply time as Vue does (`UE:1340`): a loaded row is staged only while
        // `canEditExistingRows` holds (and only if it is a row of the shown result); unknown new
        // rows are ignored by `PendingChanges::delete_rows`.
        let can_edit_existing = self.edit_state().flags().can_edit_existing
            && self.edit_state().target().is_some_and(|target| target.can_delete_existing);
        let row_count = self.result().rows.len();
        let rows: Vec<RowRef> = rows
            .iter()
            .copied()
            .filter(|row| match row {
                RowRef::Source(index) => can_edit_existing && (*index as usize) < row_count,
                RowRef::New(_) => true,
            })
            .collect();
        if rows.is_empty() {
            return;
        }
        if self.editing_cell().is_some_and(|(row, _)| rows.contains(&row)) {
            self.drop_editor();
        }
        self.keep_row_selection(cx, |grid, cx| grid.update_pending(cx, |pending| pending.delete_rows(&rows)));
    }

    /// `deleteRowDetails` (`DG:4702-4711`): the table header, then one JSON line per row.
    fn delete_details(&self, rows: &[RowRef], cx: &gpui_kit::App) -> String {
        let table = self.edit_state().target().map(|target| target.table_meta.table_name.clone()).unwrap_or_default();
        let header = if table.is_empty() {
            t(cx, "dangerDialog.deleteRowDetailsNoTable").to_string()
        } else {
            t_args(cx, "dangerDialog.deleteRowDetails", &[("table", &table)]).to_string()
        };
        let sources: Vec<String> = (0..self.data.result.columns.len())
            .map(|col| {
                self.edit_state()
                    .target()
                    .and_then(|target| target.source_columns.as_ref())
                    .and_then(|sources| sources.get(col).cloned().flatten())
                    .unwrap_or_else(|| self.data.result.columns[col].clone())
            })
            .collect();
        let lines = rows.iter().map(|row| {
            let mut object = serde_json::Map::new();
            for (col, name) in sources.iter().enumerate() {
                let value = self.current_value(*row, col);
                let column_type = self.data.result.column_types.get(col).map(String::as_str);
                let text = match value {
                    Value::Null => "NULL".to_owned(),
                    other => crate::grid::cell_text_for_column(&other, column_type, self.data.max_chars).to_string(),
                };
                object.insert(name.clone(), Value::String(text));
            }
            Value::Object(object).to_string()
        });
        std::iter::once(header).chain(lines).collect::<Vec<_>>().join("\n")
    }

    /// `requestDeleteRows` (`UE:1384-1394`): the in-app confirmation when
    /// `confirmDangerousSqlExecution` is on (Ruling R1), else the rows are staged at once.
    pub fn request_delete_rows(&mut self, rows: Vec<RowRef>, cx: &mut Context<Self>) {
        if rows.is_empty() {
            return;
        }
        let confirm = cx.try_global::<EditorSettingsView>().is_none_or(|view| view.confirm_dangerous_sql_execution());
        if !confirm {
            self.apply_delete_rows(&rows, cx);
            return;
        }
        let count = rows.len();
        let count_text = count.to_string();
        let mut spec = DangerConfirm::new("");
        spec.message = Some(if count > 1 {
            t_args(cx, "dangerDialog.deleteRowsMessage", &[("count", &count_text)])
        } else {
            t(cx, "dangerDialog.deleteRowMessage")
        });
        spec.details = Some(self.delete_details(&rows, cx));
        spec.confirm_label = Some(if count > 1 {
            t_args(cx, "grid.deleteRows", &[("count", &count_text)])
        } else {
            t(cx, "grid.deleteRow")
        });
        spec.close_on_confirm = false;
        // The rows are `RowRef`s of the result shown now: a source index means nothing on
        // another page / reload. Vue drops every pending change that references replaced rows
        // (`UE:2031-2046`); a confirm that lands after the rows were replaced stages nothing.
        let shown = std::sync::Arc::downgrade(self.result());
        let mut ticket = enqueue_danger_confirm(spec, cx);
        cx.spawn(async move |this, cx| {
            if matches!(ticket.next().await, Some(DangerConfirmEvent::Confirmed { .. })) {
                let _ = this.update(cx, |grid, cx| grid.confirm_delete_rows(&shown, &rows, cx));
                ticket.close(cx);
            }
        })
        .detach();
    }

    /// `confirmDeleteRow` (`UE:1396-1402`), applied only while the grid still shows the result the
    /// rows were picked from. Returns whether the rows went to `apply_delete_rows`.
    pub(crate) fn confirm_delete_rows(
        &mut self,
        shown: &std::sync::Weak<crate::grid::CompactResult>,
        rows: &[RowRef],
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.shows(shown) {
            return false;
        }
        self.apply_delete_rows(rows, cx);
        true
    }

    /// `deleteCurrentRow` (`DG:8648-8660`): the toolbar button and the `deleteCurrentRow` shortcut.
    pub fn delete_current_row(&mut self, cx: &mut Context<Self>) -> bool {
        let rows = self.deletable_rows(self.selected_or_current_rows());
        if rows.is_empty() {
            return false;
        }
        self.request_delete_rows(rows, cx);
        true
    }

    /// `copyCurrentRow` (`DG:8636-8646`): clone the selected or current rows.
    pub fn copy_current_row(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.can_insert_rows() {
            return false;
        }
        let rows = self.selected_or_current_rows();
        if rows.is_empty() {
            return false;
        }
        self.clone_rows(rows, window, cx);
        true
    }

    /// The row menu's Clone / Restore / Delete (`DG:11450-11454`): several rows when more than one
    /// is selected, else the row under the pointer.
    fn context_rows(&self) -> Vec<RowRef> {
        if self.multi_row_count() > 1 {
            return self.affected_rows();
        }
        self.rows.context_cell.and_then(|cell| self.row_ref_at(cell.row)).into_iter().collect()
    }

    /// Runs the row, copy and Add Row menu rows. Returns whether `action` was one of them.
    pub(crate) fn run_row_action(&mut self, action: GridMenuAction, cx: &mut Context<Self>) -> bool {
        match action {
            GridMenuAction::CloneRows => {
                let rows = self.context_rows();
                self.in_window(cx, move |grid, window, cx| grid.clone_rows(rows, window, cx));
            }
            GridMenuAction::RestoreRows => {
                let rows = self.context_rows();
                self.restore_rows(rows, cx);
            }
            GridMenuAction::DeleteRows => {
                let rows = if self.multi_row_count() > 1 {
                    self.deletable_rows(self.affected_rows())
                } else {
                    self.context_rows()
                };
                self.request_delete_rows(rows, cx);
            }
            GridMenuAction::InsertMultiple => {
                self.in_window(cx, |grid, window, cx| grid.open_insert_rows_dialog(window, cx))
            }
            GridMenuAction::InsertAt(position) => self.set_insert_position(position, cx),
            GridMenuAction::CopyDefault => copy::copy_selection(self, cx).detach(),
            GridMenuAction::CopyAs(extractor) => copy::copy_with_extractor(self, extractor, None, cx).detach(),
            GridMenuAction::CopySqlInsert { exclude_primary_keys } => {
                copy::copy_with_extractor(self, "sql-inserts", Some(exclude_primary_keys), cx).detach()
            }
            GridMenuAction::CopyCell => copy::copy_cell(self, cx),
            GridMenuAction::CopyRowsJson => copy::copy_rows_json(self, cx),
            GridMenuAction::CopyAll => copy::copy_all(self, cx),
            GridMenuAction::Paste => self.in_window(cx, |grid, window, cx| {
                grid.paste_from_clipboard(window, cx);
            }),
            _ => return false,
        }
        true
    }

    /// `copyHeaderColumnOrSelected` / `openCopyAllColumnNamesDialog` (`DG:9746-9762`): the names
    /// go through the Copy Column Names dialog.
    pub fn open_copy_column_names_dialog(&mut self, names: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        if names.is_empty() {
            return;
        }
        let comments: std::collections::HashMap<String, String> = self
            .data
            .result
            .columns
            .iter()
            .enumerate()
            .filter_map(|(col, name)| {
                self.data.tooltip_comments.get(col).cloned().flatten().map(|comment| (name.clone(), comment))
            })
            .collect();
        let db = self.db_type();
        let dialog = cx.new(|cx| CopyColumnNamesDialog::new(names, db, comments, cx));
        let focus = dialog.read(cx).focus_handle().clone();
        if !overlay::show_prompt(dialog.clone().into(), ds(COPY_COLUMN_NAMES_DIALOG_WIDTH), window, cx) {
            return;
        }
        focus.focus(window, cx);
        self.rows.dialog =
            Some(cx.subscribe_in(&dialog, window, |this, _, event: &CopyColumnNamesEvent, window, cx| {
                this.rows.dialog = None;
                if let CopyColumnNamesEvent::Copy(text) = event {
                    crate::grid::header::copy_text(text.clone(), cx);
                }
                window.focus(&this.focus, cx);
            }));
    }
}

// ---------------------------------------------------------------- paste

impl DataGrid {
    /// `pasteStartCell` (`DG:7969-7975`): the range's first cell, else row 0 of the first selected column.
    fn paste_start_cell(&self) -> Option<CellPos> {
        let selection = self.selection();
        if let Some(range) = selection.range() {
            return Some(range.start);
        }
        let first = selection.selected_columns().iter().copied().find(|col| *col < self.display_cols())?;
        Some(CellPos::new(0, first))
    }

    /// `hasSelection` of `claimDataGridPaste` (`DG:7952`): a range, a column selection, or a blank
    /// new row waiting for a batch.
    fn has_paste_selection(&self) -> bool {
        let selection = self.selection();
        selection.range().is_some() || !selection.selected_columns().is_empty() || self.batch_append_target().is_some()
    }

    /// `batchAppendPasteTargetRowId` (`DG:7875-7885`): the new row whose number was clicked, still
    /// the only selected row.
    fn batch_append_target(&self) -> Option<RowRef> {
        let row = self.rows.paste_row?;
        let RowRef::New(_) = row else { return None };
        if self.pending().status(row) == RowStatus::Deleted {
            return None;
        }
        let display = self.display_index_of(row)?;
        let selection = self.selection();
        (selection.selected_rows().len() == 1 && selection.selected_rows().contains(&display)).then_some(row)
    }

    /// `blankSelectionBatchAppendPasteTarget` (`DG:7905-7918`): a multi-row paste onto a selection of
    /// blank new rows starts at the first one, at the selection's first column.
    fn blank_selection_append_target(&self, matrix: &[Vec<Option<String>>]) -> Option<(RowRef, Vec<usize>)> {
        if matrix.len() <= 1 {
            return None;
        }
        let range = self.selection().range()?;
        if range.start.row == range.end.row && range.start.col != range.end.col {
            return None;
        }
        let pending = self.pending();
        let columns = self.data.result.columns.len();
        for display in range.start.row..=range.end.row {
            let row = self.row_ref_at(display)?;
            let RowRef::New(_) = row else { return None };
            if pending.status(row) == RowStatus::Deleted {
                return None;
            }
            if (0..columns).any(|col| pending.value(row, col).is_some_and(|value| !is_blank_value(value))) {
                return None;
            }
        }
        let first = self.row_ref_at(range.start.row)?;
        let visible = self.data.columns.visible();
        let start = visible.get(range.start.col).copied()?;
        drop(pending);
        if !self.edit_state().can_edit_cell(first, start) {
            return None;
        }
        Some((first, visible[range.start.col..].to_vec()))
    }

    /// `appendPastedRowsToNewRow` (`UE:1180-1252`) over the blank new row `target` and the blank new
    /// rows after it: the pasted rows fill them, the rest become new pending rows. One undo step.
    fn append_pasted_rows(
        &mut self,
        target: RowRef,
        matrix: &[Vec<Option<String>>],
        columns: &[usize],
        cx: &mut Context<Self>,
    ) -> Result<usize, AppendPasteError> {
        if !self.editable() {
            return Err(AppendPasteError::NotEditable);
        }
        if matrix.iter().all(|row| row.iter().all(|value| value.as_deref() == Some(""))) {
            return Err(AppendPasteError::EmptyPaste);
        }
        let RowRef::New(token) = target else { return Err(AppendPasteError::InvalidTarget) };
        {
            let pending = self.pending();
            if pending.new_row(token).is_none() || pending.status(target) == RowStatus::Deleted {
                return Err(AppendPasteError::InvalidTarget);
            }
            if pending.new_row(token).is_some_and(|row| !row.values.iter().all(is_blank_value)) {
                return Err(AppendPasteError::TargetNotEmpty);
            }
        }
        let pasted_columns = matrix.iter().map(Vec::len).max().unwrap_or(0);
        if pasted_columns == 0 {
            return Err(AppendPasteError::EmptyPaste);
        }
        let targets: Vec<usize> = columns.iter().copied().take(pasted_columns).collect();
        if targets.iter().any(|col| !self.edit_state().flags().editable_columns.get(*col).copied().unwrap_or(false)) {
            return Err(AppendPasteError::ReadonlyColumn);
        }
        let column_count = self.data.result.columns.len();
        let cleared = self.cleared_columns();
        let reusable = self.pending().blank_new_row_run(token, matrix.len());
        let mut rows: Vec<Vec<(usize, Value)>> = Vec::with_capacity(matrix.len());
        for (offset, pasted) in matrix.iter().enumerate() {
            let mut cells = Vec::new();
            for (position, col) in targets.iter().enumerate().take(pasted.len()) {
                // A pasted generated key must not be reused (`shouldClearColumn`).
                if cleared.get(*col).copied().unwrap_or(false) {
                    cells.push((*col, Value::Null));
                    continue;
                }
                let value = match &pasted[position] {
                    None => Value::Null,
                    Some(text) => {
                        let old = reusable
                            .get(offset)
                            .and_then(|row_token| self.pending().value(RowRef::New(*row_token), *col).cloned())
                            .unwrap_or(Value::Null);
                        self.coerce_text(text, *col, Some(&old), false)
                    }
                };
                cells.push((*col, value));
            }
            rows.push(cells);
        }
        self.note_rows_added(cx);
        let count = rows.len();
        self.keep_row_selection(cx, |grid, cx| {
            grid.update_pending(cx, |pending| pending.fill_new_rows(token, rows, column_count))
        });
        Ok(count)
    }

    /// `pasteRowsIntoSelection` (`DG:7948-7967`): one value fills the whole selection, a matrix is
    /// laid from the start cell, clipped to the grid and skipping the cells that cannot be edited.
    fn paste_rows_into_selection(&mut self, matrix: &[Vec<Option<String>>], cx: &mut Context<Self>) -> bool {
        if matrix.len() == 1 && matrix[0].len() == 1 && self.paste_fill(matrix[0][0].as_deref(), cx) {
            Toast::show(t(cx, "grid.pasted"), PASTED_TOAST, cx);
            return true;
        }
        let Some(start) = self.paste_start_cell() else { return false };
        let bounds = PasteBounds { rows: self.display_rows(), cols: self.display_cols() };
        let cells = {
            let editable = |p: CellPos| {
                let Some(col) = self.actual_col(p.col) else { return false };
                self.row_ref_at(p.row).is_some_and(|row| self.edit.can_edit_cell(row, col))
            };
            plan_paste(matrix, start, bounds, &editable)
        };
        if cells.is_empty() {
            return false;
        }
        let values: Vec<(RowRef, usize, Value, Value)> = cells
            .into_iter()
            .filter_map(|(p, value)| {
                let col = self.actual_col(p.col)?;
                let row = self.row_ref_at(p.row)?;
                let original = self.original_value(row, col);
                let old = match row {
                    RowRef::New(_) => self.current_value(row, col),
                    RowRef::Source(_) => original.clone(),
                };
                let new_value = match value {
                    None => Value::Null,
                    Some(text) => self.coerce_text(&text, col, Some(&old), false),
                };
                Some((row, col, new_value, original))
            })
            .collect();
        let applied = !values.is_empty();
        self.update_pending(cx, |pending| {
            pending.batch(|pending| {
                for (row, col, value, original) in values {
                    pending.set_cell(row, col, value, &original);
                }
            })
        });
        if applied {
            Toast::show(t(cx, "grid.pasted"), PASTED_TOAST, cx);
        }
        applied
    }

    /// `fillSelectionWithValue(value)` for a paste: the whole editable selection, one undo step.
    fn paste_fill(&mut self, value: Option<&str>, cx: &mut Context<Self>) -> bool {
        let before = self.pending().generation();
        let filled = self.fill_selection(value, false);
        if self.pending().generation() != before {
            self.pending_changed(cx);
        }
        filled
    }

    /// `pasteTextIntoGrid` (`DG:7928-7940`).
    pub fn paste_text(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        let matrix = copy::with_remembered(|internal| super::clipboard::parse_clipboard(text, internal));
        if let Some(target) = self.batch_append_target() {
            let columns = self.data.columns.visible().to_vec();
            return self.append_parsed(target, &matrix, &columns, cx);
        }
        if let Some((target, columns)) = self.blank_selection_append_target(&matrix) {
            return self.append_parsed(target, &matrix, &columns, cx);
        }
        self.paste_rows_into_selection(&matrix, cx)
    }

    /// `appendParsedRowsToBlankTarget` (`DG:7914-7926`): the error toast or "Pasted!".
    fn append_parsed(
        &mut self,
        target: RowRef,
        matrix: &[Vec<Option<String>>],
        columns: &[usize],
        cx: &mut Context<Self>,
    ) -> bool {
        match self.append_pasted_rows(target, matrix, columns, cx) {
            Ok(_) => {
                self.rows.paste_row = None;
                Toast::show(t(cx, "grid.pasted"), PASTED_TOAST, cx);
                true
            }
            Err(error) => {
                if matches!(error, AppendPasteError::InvalidTarget | AppendPasteError::TargetNotEmpty) {
                    self.rows.paste_row = None;
                }
                Toast::show(t(cx, error.message_key()), PASTE_ERROR_TOAST, cx);
                false
            }
        }
    }

    /// `cutSelection` (`DG:8368-8385`): the range copied as TSV, then NULLed in one undo step.
    /// `Mod+X` needs an editable grid and a range.
    pub fn cut_selection(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.editable() || self.selection().range().is_none() {
            return false;
        }
        let copied = copy::copy_with_extractor(self, "tsv", None, cx);
        cx.spawn(async move |this, cx| {
            if matches!(copied.await, Ok(copy::CopyOutcome::Copied { .. })) {
                let _ = this.update(cx, |grid, cx| {
                    grid.paste_fill(None, cx);
                });
            }
        })
        .detach();
        true
    }

    /// `pasteClipboardIntoSelection` (`DG:7868-7874`): the system clipboard's text.
    pub fn paste_from_clipboard(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.editable() {
            return false;
        }
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else { return false };
        self.paste_text(&text, cx)
    }

    /// `claimDataGridPaste` + `onGridPaste` (`DG:7948-7960`): `Mod+V` is the grid's whenever it has
    /// the focus; it pastes only into an editable grid with a selection.
    pub(crate) fn paste_shortcut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editable() && self.has_paste_selection() {
            self.paste_from_clipboard(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(entries: &[GridMenuEntry]) -> Vec<String> {
        crate::grid::menus::describe(entries)
            .into_iter()
            .map(|row| row.split('|').next().unwrap_or_default().to_owned())
            .collect()
    }

    #[test]
    fn add_row_menu_matches_vue() {
        let items = add_row_menu(InsertPosition::Below, true);
        assert_eq!(
            keys(&items),
            [
                "grid.insertMultipleRows",
                "sep",
                "grid.insertPositionAbove",
                "grid.insertPositionBelow",
                "grid.insertPositionEnd"
            ]
        );
        // The check is on the current position; Above / Below need one real row selected.
        assert_eq!(items.iter().map(|item| item.selected).collect::<Vec<_>>(), [false, false, true, false]);
        assert!(items.iter().all(|item| item.enabled));
        let blocked = add_row_menu(InsertPosition::End, false);
        assert_eq!(blocked.iter().map(|item| item.enabled).collect::<Vec<_>>(), [true, false, false, true]);
        assert!(blocked[3].selected);
        assert_eq!(InsertPosition::default(), InsertPosition::Below);
    }
}
