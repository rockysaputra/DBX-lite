//! Column operations (Task 4): add, copy, drop and restore, remove, reorder and the local column
//! order, the column search, `addItemForActiveTab` and the focused-column keys
//! (`TableStructureEditor.vue`, "TSE").
//!
//! The first half is pure (ids come from a `create_id` closure, as Vue's `uuid`); the editor half
//! applies it to the draft, keeps the grid's selection and focus in step and stores the local order
//! (`grid::layout_store`, `CLS:127-155`).

use std::cell::Cell;
use std::time::Duration;

use dbx_core::models::connection::DatabaseType;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    div, prelude::*, AnyElement, App, Context, Entity, Focusable, FontWeight, SharedString, Subscription, Window,
};

use super::column_rules::{
    can_drop_column, can_drop_column_at, can_edit_sql_server_identity, can_show_column_drag_controls, column_gates,
    uses_local_column_order, visible_column_fields, ColumnField,
};
use super::relations::{can_edit_foreign_keys, can_edit_triggers};
use super::state::{ColumnSelection, EditorContext, EditorState};
use super::surface::{with_window, StructureEditor};
use super::tab::initial_target_search;
use super::tab_strip::{icon, tool_button, ToolKind};
use crate::grid::columns::{column_order_keys, ordered_indexes};
use crate::grid::layout_store::{
    cached_table_column_order, load_table_column_order, remove_table_column_order, save_table_column_order,
    table_column_order_scope_key,
};
use crate::i18n::t;
use crate::icons::IconName;
use crate::query::rules::js_trim;
use crate::structure::capabilities::{can_add_table_structure_column, TableInfoTab};
use crate::structure::data_types::{data_type_options, default_new_column_data_type, merge_data_type_options};
use crate::structure::draft::{
    clone_column_draft_as_new, has_local_table_column_order_change, resolve_insert_column_index, ColumnDraft,
    ColumnExtra,
};
use crate::theme::DbxTheme;
use crate::widgets::form_grid::{CellRef, RowSelection, MONO_FAMILY};
use crate::workspace::metrics::ds;
use crate::workspace::title_bar::Toast;

/// `toast(t("structureEditor.localColumnOrderNotice"), 4000)` (`TSE:2714`).
pub const LOCAL_COLUMN_ORDER_NOTICE: Duration = Duration::from_millis(4_000);
/// The search highlight's `setTimeout(…, 1800)` (`TSE:3084`).
pub const SEARCH_HIGHLIGHT: Duration = Duration::from_millis(1_800);
/// The shortcut hints of Add Column, copy and drop (`TSE:4361`, `:4474`, `:4487`); they show after
/// `FIELD_SHORTCUT_TOOLTIP_DELAY_MS` (500 ms, `TSE:523`), GPUI's default tooltip delay.
pub const ADD_COLUMN_SHORTCUT_HINT: &str = "Shift+Enter";
pub const COPY_COLUMN_SHORTCUT_HINT: &str = "⌘/Ctrl+D";
pub const DROP_COLUMN_SHORTCUT_HINT: &str = "⌘/Ctrl+Del";

// ---------------------------------------------------------------------------------------------
// Pure operations
// ---------------------------------------------------------------------------------------------

/// The new column of `addColumn` (`TSE:2584-2598`): `new:{uuid}`, empty name, the dialect's default
/// type over `options` (`dataTypeOptions`, the merged list), nullable.
pub fn new_column(db: Option<DatabaseType>, options: &[String], create_id: &mut dyn FnMut() -> String) -> ColumnDraft {
    ColumnDraft {
        id: format!("new:{}", create_id()),
        name: String::new(),
        data_type: default_new_column_data_type(db, options),
        enum_values: Some(Vec::new()),
        is_nullable: true,
        default_value: String::new(),
        comment: String::new(),
        is_primary_key: false,
        extra: ColumnExtra::default(),
        character_set: Some(String::new()),
        collation: Some(String::new()),
        original: None,
        original_position: None,
        marked_for_drop: false,
        rest: serde_json::Map::new(),
    }
}

/// `addColumn`'s insert (`TSE:2599-2601`): right below `after` when it exists, else after the
/// selected row (`resolveInsertColumnIndex`). Returns the inserted id.
pub fn add_column(
    columns: &mut Vec<ColumnDraft>,
    after: Option<&str>,
    selected: Option<&str>,
    column: ColumnDraft,
) -> String {
    let source = after.and_then(|after| columns.iter().position(|item| item.id == after));
    let at = match source {
        Some(index) => index + 1,
        None => resolve_insert_column_index(columns, selected),
    };
    let id = column.id.clone();
    columns.insert(at, column);
    id
}

/// `copyColumn` (`TSE:2570-2576`): a new copy right below the source; `None` for a missing or dropped
/// source. The caller checks `canAddColumn`.
pub fn copy_column(
    columns: &mut Vec<ColumnDraft>,
    source: &str,
    create_id: &mut dyn FnMut() -> String,
) -> Option<String> {
    let index = columns.iter().position(|item| item.id == source)?;
    if columns[index].marked_for_drop {
        return None;
    }
    let copy = clone_column_draft_as_new(&columns[index], create_id);
    let id = copy.id.clone();
    columns.insert(index + 1, copy);
    Some(id)
}

/// `copyColumnRows` (`TSE:3215-3227`): each source that is not dropped gets its copy right below it,
/// inserted bottom-up so the earlier sources keep their index. Returns the copies' ids top-down.
pub fn copy_column_rows(
    columns: &mut Vec<ColumnDraft>,
    sources: &[String],
    create_id: &mut dyn FnMut() -> String,
) -> Vec<String> {
    let live: Vec<&String> =
        sources.iter().filter(|id| columns.iter().any(|column| &column.id == *id && !column.marked_for_drop)).collect();
    let mut copied = Vec::new();
    for id in live.into_iter().rev() {
        let Some(index) = columns.iter().position(|column| &column.id == id) else { continue };
        let copy = clone_column_draft_as_new(&columns[index], create_id);
        copied.insert(0, copy.id.clone());
        columns.insert(index + 1, copy);
    }
    copied
}

/// Drops `id` from the selection set, the active row and the anchor (`TSE:3192-3199`, `:2627-2633`).
fn unselect(sel: &mut ColumnSelection, id: &str) {
    sel.ids.retain(|selected| selected != id);
    if sel.active.as_deref() == Some(id) {
        sel.active = None;
    }
    if sel.anchor.as_deref() == Some(id) {
        sel.anchor = None;
    }
}

/// `toggleDropColumn` (`TSE:3188-3201`): only a droppable column toggles; a dropped row leaves the
/// selection. True when it toggled. The brief's signature had no context; `canDropColumn` needs it.
pub fn toggle_drop_column(
    columns: &mut [ColumnDraft],
    id: &str,
    sel: &mut ColumnSelection,
    ctx: &EditorContext,
) -> bool {
    let Some(column) = columns.iter_mut().find(|column| column.id == id) else { return false };
    if !can_drop_column(column, ctx, ctx.create_mode()) {
        return false;
    }
    column.marked_for_drop = !column.marked_for_drop;
    if column.marked_for_drop {
        unselect(sel, id);
    }
    true
}

/// `removeNewColumn` (`TSE:2625-2634`). True when a column was removed.
pub fn remove_new_column(columns: &mut Vec<ColumnDraft>, id: &str, sel: &mut ColumnSelection) -> bool {
    let before = columns.len();
    columns.retain(|column| column.id != id);
    unselect(sel, id);
    columns.len() != before
}

/// `dropOrRemoveColumns` (`TSE:3236-3244`): an existing column is marked for drop (when it is not
/// already), a new one is removed.
pub fn drop_or_remove_columns(
    columns: &mut Vec<ColumnDraft>,
    ids: &[String],
    sel: &mut ColumnSelection,
    ctx: &EditorContext,
) {
    for id in ids {
        let Some(column) = columns.iter().find(|column| &column.id == id) else { continue };
        if column.original.is_some() {
            if !column.marked_for_drop {
                toggle_drop_column(columns, id, sel, ctx);
            }
        } else {
            remove_new_column(columns, id, sel);
        }
    }
}

/// `moveColumnTo`'s splice (`TSE:2892-2897`): `insertion` indexes the rows before the move.
pub fn move_column(columns: &mut Vec<ColumnDraft>, from: usize, insertion: usize) {
    if from >= columns.len() {
        return;
    }
    let column = columns.remove(from);
    let at = if insertion > from { insertion - 1 } else { insertion };
    columns.insert(at.min(columns.len()), column);
}

/// `applyStoredLocalColumnOrder`'s reorder (`TSE:2690-2700`) of the drafts by stored order keys.
pub fn apply_local_column_order(columns: &[ColumnDraft], ordered_keys: &[String]) -> Vec<ColumnDraft> {
    if ordered_keys.is_empty() {
        return columns.to_vec();
    }
    let names: Vec<String> = columns.iter().map(|column| column.name.clone()).collect();
    let keys = column_order_keys(&names, &[]);
    ordered_indexes(&keys, ordered_keys).into_iter().map(|index| columns[index].clone()).collect()
}

/// `localColumnOrderKeys` (`TSE:2681`): the order keys of every column (`uniqueDataGridColumnOrderKeys`).
pub fn local_column_order_keys(columns: &[ColumnDraft]) -> Vec<String> {
    let names: Vec<String> = columns.iter().map(|column| column.name.clone()).collect();
    column_order_keys(&names, &[])
}

/// `filteredColumnRowIds` (`TSE:1092-1106`): the ids whose name or comment contains the trimmed,
/// case-folded query, in row order; none for a blank query.
pub fn column_search_matches(columns: &[ColumnDraft], query: &str) -> Vec<String> {
    let query = js_trim(query).to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    columns
        .iter()
        .filter(|column| [&column.name, &column.comment].iter().any(|value| value.to_lowercase().contains(&query)))
        .map(|column| column.id.clone())
        .collect()
}

/// `scrollToColumnSearchMatch`'s step (`TSE:3079-3080`): the match after (or before, `step = -1`)
/// the current one, wrapping; the first after nothing.
pub fn next_search_match(matches: &[String], current: Option<&str>, step: i32) -> Option<String> {
    if matches.is_empty() {
        return None;
    }
    let len = matches.len() as i64;
    let current =
        current.and_then(|current| matches.iter().position(|id| id == current)).map_or(-1, |index| index as i64);
    let next = (current + i64::from(step) + len).rem_euclid(len) as usize;
    matches.get(next).or(matches.first()).cloned()
}

/// What `addItemForActiveTab` adds (`TSE:3788-3806`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddItem {
    Column,
    Index,
    ForeignKey,
    Trigger,
}

/// `addItemForActiveTab`'s choice (`TSE:3788-3806`): Columns with `canAddColumn`, Indexes with the
/// `createIndex` capability, Foreign Keys with `canEditForeignKeys`, Triggers with `canEditTriggers`
/// while they are not loading; nothing elsewhere.
pub fn add_item_for_tab(
    tab: TableInfoTab,
    state: &EditorState,
    ctx: &EditorContext,
    create_mode: bool,
) -> Option<AddItem> {
    match tab {
        TableInfoTab::Columns if can_add_table_structure_column(ctx.db(), create_mode) => Some(AddItem::Column),
        TableInfoTab::Indexes if ctx.caps.caps.create_index => Some(AddItem::Index),
        TableInfoTab::ForeignKeys if can_edit_foreign_keys(ctx) => Some(AddItem::ForeignKey),
        TableInfoTab::Triggers if can_edit_triggers(ctx) && !state.secondary.triggers => Some(AddItem::Trigger),
        _ => None,
    }
}

/// The selection as the grid holds it.
pub fn row_selection(sel: &ColumnSelection) -> RowSelection {
    RowSelection { selected: sel.ids.clone(), active: sel.active.clone(), anchor: sel.anchor.clone() }
}

/// A shortcut hint tooltip: `font-mono font-medium` (`TSE:4361`).
pub(super) fn shortcut_tooltip(text: SharedString) -> impl Fn(&mut Window, &mut App) -> gpui_kit::AnyView + 'static {
    move |window, cx| {
        let text = text.clone();
        Tooltip::element(move |_, _| div().font_family(MONO_FAMILY).font_weight(FontWeight::MEDIUM).child(text.clone()))
            .build(window, cx)
    }
}

// ---------------------------------------------------------------------------------------------
// Editor state
// ---------------------------------------------------------------------------------------------

/// The focused-column keys of `onStructureEditorKeydown` (`TSE:3832-3850`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColumnShortcut {
    /// Shift+Enter: `addColumn(focusedColumn)`.
    AddAfter,
    /// Mod+D: `copyColumn(focusedColumn)`.
    Copy,
    /// Mod+Delete: drop an existing column, remove a new one.
    Drop,
    /// macOS Cmd+Backspace: as [`Self::Drop`], but only on an empty input (`TSE:3822-3826`), so
    /// "delete to the line start" keeps working while text is edited.
    DropIfEmpty,
}

/// Notice, local-order, search and context-menu state of the column operations.
#[derive(Default)]
pub struct ColumnOpsState {
    /// `localColumnOrderNoticeShown` (`TSE:2643`).
    pub(super) notice_shown: bool,
    /// The stored local order was asked for once (`order_prefetch`).
    order_requested: bool,
    /// A load applied the stored order before it was read: apply it once it arrives.
    order_missed: Cell<bool>,
    /// The column search box (`columnSearchInputRef`, `TSE:4337`).
    pub(super) search: Option<Entity<InputState>>,
    search_sub: Option<Subscription>,
    /// `highlightedColumnId` (`TSE:3081`) and the generation of its 1800 ms timer.
    pub(super) highlighted: Option<String>,
    highlight_generation: u64,
    /// `appliedInitialTargetScrollKey` (`TSE:4022`).
    target_scroll_key: Option<String>,
    /// The column context menu (`column_menu.rs`).
    pub(super) menu: Option<Entity<crate::widgets::context_menu::ContextMenu<super::column_menu::ColumnMenuAction>>>,
    pub(super) menu_sub: Option<Subscription>,
    /// The row the open menu belongs to and its entries.
    pub(super) menu_row: Option<String>,
    pub(super) menu_entries: Vec<super::column_menu::ColumnMenuEntry>,
}

/// The column input that holds the focus (`focusedEditableColumn`, `TSE:3808-3814`) and its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FocusedColumnInput {
    pub id: String,
    pub text: String,
}

/// `uuid()`.
fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

impl StructureEditor {
    // ------------------------------------------------------------------ the local column order

    /// `localTableColumnOrderScopeKey` (`TSE:2672-2679`).
    pub fn local_column_order_scope_key(&self) -> String {
        let target = &self.ctx.target;
        table_column_order_scope_key(
            &target.connection_id,
            &target.database,
            target.schema.as_deref(),
            &target.table_name,
        )
    }

    /// The stored local column order keys (`loadTableDataGridColumnOrder`, `TSE:2690-2700`); empty
    /// when the dialect reorders physically or nothing is stored. Vue reads `localStorage` at once;
    /// the row is read on the runtime here, so a load that comes first applies it when it arrives
    /// ([`Self::prefetch_local_column_order`]).
    pub(super) fn stored_local_column_order(&self, cx: &App) -> Vec<String> {
        if !uses_local_column_order(&self.ctx) {
            return Vec::new();
        }
        match cached_table_column_order(&self.local_column_order_scope_key(), cx) {
            Some(order) => order,
            None => {
                self.column_ops.order_missed.set(true);
                Vec::new()
            }
        }
    }

    /// Reads the stored local order once (at the mount), so the first load finds it cached. A load
    /// that ran before it arrived gets it applied now, unless the user reordered meanwhile.
    pub(super) fn prefetch_local_column_order(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.column_ops.order_requested || !uses_local_column_order(&self.ctx) {
            return;
        }
        self.column_ops.order_requested = true;
        let key = self.local_column_order_scope_key();
        if cached_table_column_order(&key, cx).is_some() {
            return;
        }
        let load = load_table_column_order(&key, cx);
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let order = load.await;
            with_window(&this, handle, cx, |this, window, cx| this.apply_late_local_column_order(&order, window, cx));
        })
        .detach();
    }

    fn apply_late_local_column_order(&mut self, order: &[String], window: &mut Window, cx: &mut Context<Self>) {
        if !self.column_ops.order_missed.replace(false) || order.is_empty() {
            return;
        }
        let columns = &self.state.draft.columns;
        if columns.is_empty() || has_local_table_column_order_change(columns) {
            return;
        }
        let ordered = apply_local_column_order(columns, order);
        if ordered == *columns {
            return;
        }
        self.state.draft.columns = ordered;
        self.draft_changed(window, cx);
    }

    /// `persistLocalColumnOrder(showNotice)` (`TSE:2703-2715`): the order keys are stored while the
    /// order differs from the database's, the row is cleared once it matches again; the notice shows
    /// once per editor. `notifyTableDataGridColumnOrderChanged` has no listener yet: GPUI data tabs do
    /// not read the table order (parity-gaps "Table-data column order").
    pub(super) fn persist_local_column_order(&mut self, show_notice: bool, cx: &mut Context<Self>) {
        if !uses_local_column_order(&self.ctx) {
            return;
        }
        let key = self.local_column_order_scope_key();
        let columns = &self.state.draft.columns;
        if has_local_table_column_order_change(columns) {
            save_table_column_order(&key, &local_column_order_keys(columns), cx);
        } else {
            remove_table_column_order(&key, cx);
        }
        // The row is now cached as written: a late read must not reorder over it.
        self.column_ops.order_missed.set(false);
        if !show_notice || self.column_ops.notice_shown {
            return;
        }
        self.column_ops.notice_shown = true;
        Toast::show(t(cx, "structureEditor.localColumnOrderNotice"), LOCAL_COLUMN_ORDER_NOTICE, cx);
    }

    /// The local-order notice has shown in this editor.
    pub fn local_column_order_notice_shown(&self) -> bool {
        self.column_ops.notice_shown
    }

    // ------------------------------------------------------------------ selection and focus

    /// `setColumnSelection`: the state and the grid's selection.
    fn set_column_selection(&mut self, selection: ColumnSelection, cx: &mut Context<Self>) {
        self.state.column_selection = selection;
        self.push_column_selection(cx);
    }

    /// Brings the grid's selection in line with the state's (an op or a tab switch changed it).
    pub(super) fn push_column_selection(&mut self, cx: &mut Context<Self>) {
        let Some(grid) = self.columns.grid.clone() else { return };
        let want = row_selection(&self.state.column_selection);
        if grid.read(cx).selection() != &want {
            grid.update(cx, |grid, cx| grid.set_selection(want, cx));
        }
    }

    /// `focusColumnNameInput` (`TSE:2332-2339`): the row scrolls into view and its name input takes the
    /// focus with the text selected (`FormGrid::focus_cell`, which also selects the row as Vue's
    /// `focusin` does).
    fn focus_column_name(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.active_tab != TableInfoTab::Columns {
            return;
        }
        self.sync_columns_grid(window, cx);
        let Some(grid) = self.columns.grid.clone() else { return };
        let Some(row) = self.state.draft.columns.iter().position(|column| column.id == id) else { return };
        let Some(col) = visible_column_fields(&self.ctx).iter().position(|(field, _)| *field == ColumnField::Name)
        else {
            return;
        };
        grid.update(cx, |grid, cx| grid.focus_cell(CellRef { row, col }, window, cx));
    }

    /// `canAddColumn` (`TSE:1122`).
    fn can_add_column(&self) -> bool {
        can_add_table_structure_column(self.ctx.db(), self.ctx.create_mode())
    }

    // ------------------------------------------------------------------ add, copy, drop, remove

    /// `addItemForActiveTab` (`TSE:3788-3806`): true when a row was added.
    pub fn add_item_for_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let tab = self.state.active_tab;
        match add_item_for_tab(tab, &self.state, &self.ctx, self.ctx.create_mode()) {
            Some(AddItem::Column) => self.add_column(None, window, cx),
            Some(AddItem::Index) => self.add_index(window, cx),
            Some(AddItem::ForeignKey) => self.add_foreign_key(window, cx),
            Some(AddItem::Trigger) => self.add_trigger(window, cx),
            None => return false,
        }
        true
    }

    /// `addColumn(afterColumn?)` (`TSE:2581-2605`): Add Column, Shift+Enter and Mod+N.
    pub fn add_column(&mut self, after: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_add_column() {
            return;
        }
        if self.state.active_tab != TableInfoTab::Columns {
            self.set_active_tab(TableInfoTab::Columns, window, cx);
        }
        let db = self.ctx.db();
        let options = merge_data_type_options(self.columns.dynamic_type_options(), data_type_options(db));
        let column = new_column(db, &options, &mut new_id);
        let selected = self.state.column_selection.active.clone();
        let id = add_column(&mut self.state.draft.columns, after, selected.as_deref(), column);
        self.set_column_selection(single(&id), cx);
        if uses_local_column_order(&self.ctx) {
            self.persist_local_column_order(false, cx);
        }
        self.draft_changed(window, cx);
        self.focus_column_name(&id, window, cx);
    }

    /// The copy button, Mod+D and the menu's single copy (`copyColumn`, `TSE:2570-2579`).
    pub fn copy_column(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_add_column() {
            return;
        }
        let Some(copy) = copy_column(&mut self.state.draft.columns, id, &mut new_id) else { return };
        self.set_column_selection(single(&copy), cx);
        if uses_local_column_order(&self.ctx) {
            self.persist_local_column_order(false, cx);
        }
        self.draft_changed(window, cx);
        self.focus_column_name(&copy, window, cx);
    }

    /// The menu's copy (`copyColumnRows`, `TSE:3215-3233`): the copies become the selection and the
    /// last one takes the focus.
    pub fn copy_column_rows(&mut self, ids: &[String], window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_add_column() {
            return;
        }
        let copied = copy_column_rows(&mut self.state.draft.columns, ids, &mut new_id);
        let Some(last) = copied.last().cloned() else { return };
        self.set_column_selection(
            ColumnSelection { ids: copied, active: Some(last.clone()), anchor: Some(last.clone()) },
            cx,
        );
        if uses_local_column_order(&self.ctx) {
            self.persist_local_column_order(false, cx);
        }
        self.draft_changed(window, cx);
        self.focus_column_name(&last, window, cx);
    }

    /// The drop / restore button, Mod+Delete on an existing column and the menu's Restore
    /// (`toggleDropColumn`, `TSE:3188`).
    pub fn toggle_drop_column(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut selection = self.state.column_selection.clone();
        if !toggle_drop_column(&mut self.state.draft.columns, id, &mut selection, &self.ctx) {
            return;
        }
        self.set_column_selection(selection, cx);
        self.draft_changed(window, cx);
    }

    /// The remove button of a new column and Mod+Delete on one (`removeNewColumn`, `TSE:2625`).
    pub fn remove_new_column(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut selection = self.state.column_selection.clone();
        if !remove_new_column(&mut self.state.draft.columns, id, &mut selection) {
            return;
        }
        self.set_column_selection(selection, cx);
        self.draft_changed(window, cx);
    }

    /// The menu's drop (`dropOrRemoveColumns`, `TSE:3236`).
    pub fn drop_or_remove_columns(&mut self, ids: &[String], window: &mut Window, cx: &mut Context<Self>) {
        let before = self.state.draft.columns.clone();
        let mut selection = self.state.column_selection.clone();
        drop_or_remove_columns(&mut self.state.draft.columns, ids, &mut selection, &self.ctx);
        self.set_column_selection(selection, cx);
        if self.state.draft.columns != before {
            self.draft_changed(window, cx);
        }
    }

    /// A row dropped by the grip (`moveColumnTo`, `TSE:2890-2899`); `to` indexes the rows before the
    /// move. A local-order dialect stores the order (with the notice once); a physical one gets SQL.
    pub fn move_column_to(&mut self, from: usize, to: usize, window: &mut Window, cx: &mut Context<Self>) {
        let drag = can_show_column_drag_controls(&self.ctx);
        if !can_drop_column_at(&self.state.draft.columns, drag, self.state.loading, self.state.saving, from, to) {
            return;
        }
        move_column(&mut self.state.draft.columns, from, to);
        self.persist_local_column_order(true, cx);
        self.draft_changed(window, cx);
    }

    // ------------------------------------------------------------------ the focused-column keys

    /// `focusedEditableColumn` (`TSE:3808-3814`): an enabled text input inside a column row holds the
    /// focus: the grid's name editor or a Custom cell's input (length, default, comment, SRID, identity
    /// seed / increment). The selects, checkboxes and buttons are not inputs, and the popovers' inputs
    /// are outside the row (reka portals them), as in Vue.
    pub fn focused_column_input(&self, window: &Window, cx: &App) -> Option<FocusedColumnInput> {
        let columns = &self.state.draft.columns;
        let live = |id: &str| columns.iter().find(|column| column.id == id && !column.marked_for_drop);
        if let Some(grid) = &self.columns.grid {
            let grid = grid.read(cx);
            let editor = grid.editor().read(cx);
            if editor.focus_handle(cx).is_focused(window) {
                let id = grid
                    .editing_cell()
                    .and_then(|cell| grid.delegate().rows.get(cell.row))
                    .map(|row| row.draft.id.clone());
                return id
                    .filter(|id| live(id).is_some())
                    .map(|id| FocusedColumnInput { id, text: editor.value().to_string() });
            }
        }
        let widgets = self.columns.widgets.borrow();
        let create_mode = self.ctx.create_mode();
        for (id, row) in widgets.iter() {
            let inputs = [&row.length, &row.default_value, &row.comment, &row.srid, &row.seed, &row.increment];
            let Some(index) = inputs.iter().position(|input| {
                input.as_ref().is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window))
            }) else {
                continue;
            };
            let column = live(id)?;
            let gates = column_gates(column, columns, &self.ctx, create_mode);
            let disabled = match index {
                0 => gates.length,
                1 => gates.default_value,
                2 => gates.comment,
                3 => gates.type_,
                _ => self.ctx.caps.dialect == "sqlserver" && !can_edit_sql_server_identity(column),
            };
            if disabled {
                return None;
            }
            let text = inputs[index].as_ref().map(|input| input.read(cx).value().to_string()).unwrap_or_default();
            return Some(FocusedColumnInput { id: id.clone(), text });
        }
        None
    }

    /// A focused-column key (`TSE:3831-3850`); true when handled. Only on the Columns tab, with an
    /// enabled column input focused, and only when the action applies (Vue lets the key through
    /// otherwise).
    pub(super) fn column_shortcut(
        &mut self,
        kind: ColumnShortcut,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.state.active_tab != TableInfoTab::Columns {
            return false;
        }
        let Some(focused) = self.focused_column_input(window, cx) else { return false };
        let Some(column) = self.state.draft.columns.iter().find(|column| column.id == focused.id).cloned() else {
            return false;
        };
        match kind {
            ColumnShortcut::AddAfter if self.can_add_column() => self.add_column(Some(&column.id), window, cx),
            ColumnShortcut::Copy if self.can_add_column() => self.copy_column(&column.id, window, cx),
            ColumnShortcut::Drop | ColumnShortcut::DropIfEmpty => {
                if kind == ColumnShortcut::DropIfEmpty && !focused.text.is_empty() {
                    return false;
                }
                if column.original.is_some() {
                    if !can_drop_column(&column, &self.ctx, self.ctx.create_mode()) {
                        return false;
                    }
                    self.toggle_drop_column(&column.id, window, cx);
                } else {
                    self.remove_new_column(&column.id, window, cx);
                }
            }
            _ => return false,
        }
        true
    }

    // ------------------------------------------------------------------ the column search

    /// The search box, created on first use: typing filters (`v-model`), Enter / Shift+Enter step
    /// through the matches (`onColumnSearchKeydown`, `TSE:3089-3093`).
    fn ensure_column_search_input(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some(input) = &self.column_ops.search {
            return input.clone();
        }
        let placeholder = t(cx, "structureEditor.searchColumns");
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let text = self.state.column_search.clone();
        input.update(cx, |input, cx| input.set_value(text, window, cx));
        let sub =
            cx.subscribe_in(&input, window, |this: &mut Self, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.state.column_search = input.read(cx).value().to_string();
                    cx.notify();
                }
                InputEvent::PressEnter { shift, .. } => {
                    this.scroll_to_column_search_match(if *shift { -1 } else { 1 }, window, cx)
                }
                _ => {}
            });
        self.column_ops.search = Some(input.clone());
        self.column_ops.search_sub = Some(sub);
        input
    }

    /// The column search box (a test seam).
    pub fn column_search_input(&self) -> Option<Entity<InputState>> {
        self.column_ops.search.clone()
    }

    /// `highlightedColumnId`.
    pub fn highlighted_column(&self) -> Option<&str> {
        self.column_ops.highlighted.as_deref()
    }

    /// `focusColumnSearch` (`TSE:3061-3068`): the Columns tab, then the box focused with its text
    /// selected.
    pub(super) fn focus_column_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.active_tab != TableInfoTab::Columns {
            self.set_active_tab(TableInfoTab::Columns, window, cx);
        }
        let input = self.ensure_column_search_input(window, cx);
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
    }

    /// `scrollToColumnSearchMatch(direction)` (`TSE:3070-3087`): a blank query focuses the box; else
    /// the next match is highlighted for 1800 ms and scrolled into view.
    pub fn scroll_to_column_search_match(&mut self, step: i32, window: &mut Window, cx: &mut Context<Self>) {
        if js_trim(&self.state.column_search).is_empty() {
            self.focus_column_search(window, cx);
            return;
        }
        let matches = column_search_matches(&self.state.draft.columns, &self.state.column_search);
        let Some(next) = next_search_match(&matches, self.column_ops.highlighted.as_deref(), step) else { return };
        let row = self.state.draft.columns.iter().position(|column| column.id == next);
        self.column_ops.highlighted = Some(next);
        if let (Some(grid), Some(row)) = (self.columns.grid.clone(), row) {
            grid.update(cx, |grid, cx| grid.scroll_to_row(row, cx));
        }
        self.column_ops.highlight_generation += 1;
        let generation = self.column_ops.highlight_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_HIGHLIGHT).await;
            let _ = this.update(cx, |this, cx| {
                if this.column_ops.highlight_generation == generation {
                    this.column_ops.highlighted = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// `applyInitialStructureTarget`'s scroll (`TSE:4022-4032`): once per target key, when a column
    /// matches, the first match is highlighted after the draw.
    fn scroll_to_initial_column_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((TableInfoTab::Columns, _, key)) = initial_target_search(&self.initial) else { return };
        if self.state.applied_target_key != key || self.column_ops.target_scroll_key.as_deref() == Some(key.as_str()) {
            return;
        }
        if column_search_matches(&self.state.draft.columns, &self.state.column_search).is_empty() {
            return;
        }
        self.column_ops.target_scroll_key = Some(key);
        cx.defer_in(window, |this, window, cx| this.scroll_to_column_search_match(1, window, cx));
    }

    /// The search box with its match-count button, then Add Column (`TSE:4335-4362`).
    pub(super) fn render_column_search_tools(
        &mut self,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let m = self.density_metrics();
        let input = self.ensure_column_search_input(window, cx);
        let query = self.state.column_search.clone();
        if input.read(cx).value().as_ref() != query {
            input.update(cx, |input, cx| input.set_value(query.clone(), window, cx));
        }
        self.scroll_to_initial_column_target(window, cx);
        // `columnSearchMatchCount`: the button shows while there is any text (`v-if="columnSearchText"`).
        let count = column_search_matches(&self.state.draft.columns, &query).len();
        let next_title = t(cx, "structureEditor.nextColumnMatch");
        let (hover, hover_text) = (theme.muted, theme.foreground);
        let count_button = (!query.is_empty()).then(|| {
            div()
                .id("structure-column-search-next")
                .debug_selector(|| "structure-column-search-next".into())
                .flex_none()
                .px(ds(4.))
                .rounded(theme.radius_sm)
                .text_size(ds(m.font_size))
                .text_color(theme.muted_foreground)
                .cursor_pointer()
                .hover(move |style| style.bg(hover).text_color(hover_text))
                .tooltip(move |window, cx| Tooltip::new(next_title.clone()).build(window, cx))
                .on_click(cx.listener(|this, _, window, cx| this.scroll_to_column_search_match(1, window, cx)))
                .child(SharedString::from(count.to_string()))
        });
        let search = div()
            .id("structure-column-search")
            .debug_selector(|| "structure-column-search".into())
            .flex_none()
            .w(ds(160.))
            .child(
                Input::new(&input)
                    .h(ds(m.control_height))
                    .rounded(ds(6.))
                    .text_size(ds(m.font_size))
                    .prefix(icon(IconName::Search, m.icon_size, theme.muted_foreground))
                    .when_some(count_button, |input, button| input.suffix(button)),
            );
        let disabled = !self.can_add_column();
        let add = tool_button(
            "structure-add-column",
            ToolKind::Primary,
            disabled,
            m,
            theme,
            cx.listener(|this, _, window, cx| this.add_column(None, window, cx)),
        )
        .child(icon(IconName::Plus, m.icon_size, theme.primary_foreground))
        .child(t(cx, "structureEditor.addColumn"))
        .when(!disabled, |button| button.tooltip(shortcut_tooltip(ADD_COLUMN_SHORTCUT_HINT.into())));
        vec![search.into_any_element(), add.into_any_element()]
    }
}

/// `selectSingleColumn` (`TSE:2356`).
fn single(id: &str) -> ColumnSelection {
    ColumnSelection { ids: vec![id.to_string()], active: Some(id.to_string()), anchor: Some(id.to_string()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(id: &str, existing: bool) -> ColumnDraft {
        let mut column = new_column(None, &["int".to_string()], &mut || id.to_string());
        column.id = id.to_string();
        column.name = id.to_string();
        if existing {
            column.original = Some(
                serde_json::from_value(serde_json::json!({
                    "name": id, "data_type": "int", "is_nullable": true, "is_primary_key": false,
                }))
                .expect("meta"),
            );
        }
        column
    }

    #[test]
    fn move_column_follows_vue_insertion_index() {
        let mut columns = vec![draft("a", true), draft("b", true), draft("c", true)];
        move_column(&mut columns, 0, 2);
        assert_eq!(columns.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["b", "a", "c"]);
        move_column(&mut columns, 2, 0);
        assert_eq!(columns.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["c", "b", "a"]);
    }

    #[test]
    fn local_order_reapplies_by_name_keys() {
        let columns = vec![draft("a", true), draft("b", true), draft("c", true)];
        let order = vec!["c\u{0}0".to_string(), "a\u{0}0".to_string()];
        let ordered = apply_local_column_order(&columns, &order);
        assert_eq!(ordered.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["c", "a", "b"]);
        assert_eq!(local_column_order_keys(&ordered), ["c\u{0}0", "a\u{0}0", "b\u{0}0"]);
    }
}
