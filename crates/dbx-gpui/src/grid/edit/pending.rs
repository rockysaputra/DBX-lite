//! The pending-change model: dirty cells, new rows and deleted rows over an unchanged result.
//!
//! Mirrors the state of `composables/useDataGridEditor.ts` (`dirtyRows`, `newRows`, `newRowMeta`,
//! `deletedRows`, the undo / redo snapshots at `:476-500`, `touchPendingChanges` at `:434`) and the
//! row status rules of `lib/dataGrid/gridRowStatus.ts:1-29`.
//!
//! Memory: this is an overlay. Only changed values are stored (a dirty cell holds its new value; a
//! new row holds one row of values). The result's rows are never copied; every operation that needs
//! an original value takes it from the caller. Undo / redo snapshots copy the overlay only, so they
//! are bounded by the number of edits (and by [`MAX_PENDING_CHANGES_HISTORY`]).
//!
//! The UI-facing "draft" quick-entry row is not part of the model (it is a grid-owned blank row;
//! [`RowStatus::Draft`] exists for the status rules).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde_json::Value;

use super::coercion::values_equal;
use super::placement::{build_ordered_rows, OrderedEntry, Placement};
use crate::grid::CompactResult;
use crate::table_data::capabilities::{uses_synthetic_row_id_key, DBX_NEO4J_ELEMENT_ID_COLUMN};
use dbx_core::models::connection::DatabaseType;

/// `DATA_GRID_MAX_BATCH_INSERT_ROWS` (`useDataGridEditor.ts:39`).
pub const DATA_GRID_MAX_BATCH_INSERT_ROWS: usize = 1000;
/// `MAX_PENDING_CHANGES_HISTORY` (`useDataGridEditor.ts:181`).
pub const MAX_PENDING_CHANGES_HISTORY: usize = 100;

/// A row of the grid: a loaded result row, or a pending new row by its stable token (> 0).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Ord, PartialOrd)]
pub enum RowRef {
    Source(u32),
    New(u32),
}

/// `RowStatus`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RowStatus {
    Clean,
    Edited,
    New,
    Deleted,
    Draft,
}

/// `RowStatusFilter`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RowStatusFilter {
    #[default]
    All,
    Changed,
    Edited,
    New,
    Deleted,
}

/// `matchesRowStatusFilter`.
pub fn matches_row_status_filter(status: RowStatus, filter: RowStatusFilter) -> bool {
    if status == RowStatus::Draft {
        return filter == RowStatusFilter::All;
    }
    match filter {
        RowStatusFilter::All => true,
        RowStatusFilter::Changed => status != RowStatus::Clean,
        RowStatusFilter::Edited => status == RowStatus::Edited,
        RowStatusFilter::New => status == RowStatus::New,
        RowStatusFilter::Deleted => status == RowStatus::Deleted,
    }
}

/// `rowStatusFilterAfterAddingRow`: a filter that would hide the new row resets to All.
pub fn row_status_filter_after_adding_row(filter: RowStatusFilter) -> RowStatusFilter {
    if matches_row_status_filter(RowStatus::New, filter) {
        filter
    } else {
        RowStatusFilter::All
    }
}

/// `shouldShowQuickEntryDraftRow`.
pub fn should_show_quick_entry_draft_row(
    editable: bool,
    has_insert_target: bool,
    quick_entry_enabled: bool,
    filter: RowStatusFilter,
    has_pending_changes: bool,
) -> bool {
    editable
        && has_insert_target
        && quick_entry_enabled
        && !has_pending_changes
        && matches_row_status_filter(RowStatus::Draft, filter)
}

/// The inputs of `canDeleteGridRowItem`.
#[derive(Clone, Copy, Debug, Default)]
pub struct DeleteRowItem {
    pub editable: bool,
    pub is_draft: bool,
    pub is_deleted: bool,
    pub is_new: bool,
    pub can_edit_existing_rows: bool,
    pub is_saving_new_row: bool,
}

/// `canDeleteGridRowItem`.
pub fn can_delete_grid_row_item(item: DeleteRowItem) -> bool {
    item.editable
        && !item.is_draft
        && !item.is_deleted
        && !item.is_saving_new_row
        && (item.is_new || item.can_edit_existing_rows)
}

/// `canEditGridCellDetail`.
pub fn can_edit_grid_cell_detail(can_edit_cell: bool, is_draft: bool) -> bool {
    can_edit_cell && !is_draft
}

/// `canApplyGridSelectionValue`.
pub fn can_apply_grid_selection_value(is_draft: bool, allow_draft: Option<bool>) -> bool {
    !is_draft || allow_draft == Some(true)
}

/// `dataGridRowsIdentityChanged` (`useDataGridEditor.ts:183`): pending changes name rows by source
/// index, so they only survive while the loaded rows are the same ones. A replacement (another
/// WHERE, sort, page, refresh) changes the result's identity; Vue lets only a prefix-preserving
/// append through (infinite scrolling). Rows live in one `Arc<CompactResult>`, so "the same
/// objects" is `Arc::ptr_eq`; `appended_from_row_count` is the loader's own statement that `next`
/// is `previous` plus rows appended after that many.
pub fn rows_identity_changed(
    previous: Option<&Arc<CompactResult>>,
    next: &Arc<CompactResult>,
    appended_from_row_count: Option<usize>,
) -> bool {
    let Some(previous) = previous else { return true };
    if Arc::ptr_eq(previous, next) {
        return false;
    }
    let previous_len = previous.rows.len();
    !(appended_from_row_count == Some(previous_len) && previous_len <= next.rows.len())
}

/// The row `resolveDataGridNewRowCellPlaceholder` looks at (`DataGridNewRowPlaceholderRow`).
#[derive(Clone, Copy, Debug)]
pub struct PlaceholderRow<'a> {
    pub data: &'a [Value],
    pub is_new: bool,
    pub is_draft: bool,
}

/// `resolveDataGridNewRowCellPlaceholder` (`lib/dataGrid/dataGridDefaultPlaceholder.ts:11-21`): the
/// grey text of an empty cell in a new or draft row: the column default when it is a real value,
/// else `draft_fallback` for the draft row.
pub fn new_row_cell_placeholder(
    row: Option<PlaceholderRow<'_>>,
    column_index: usize,
    column_default: Option<&str>,
    draft_fallback: &str,
) -> Option<String> {
    let row = row?;
    if (!row.is_new && !row.is_draft) || !row.data.get(column_index).is_some_and(Value::is_null) {
        return None;
    }
    if let Some(raw) = column_default {
        let normalized = super::coercion::js_trim(raw);
        if !normalized.is_empty() && normalized.to_uppercase() != "NULL" {
            return Some(raw.to_owned());
        }
    }
    row.is_draft.then(|| draft_fallback.to_owned())
}

/// `shouldClearClonedColumn` (`useDataGridEditor.ts:1276`): columns the database generates must
/// not be copied into a cloned (or pasted-over) new row, or the save fails on a duplicate key.
/// `extra` and `column_default` come from the table metadata of the column (`None` when unknown).
pub fn should_clear_cloned_column(
    database_type: Option<DatabaseType>,
    column_name: &str,
    extra: Option<&str>,
    column_default: Option<&str>,
) -> bool {
    use std::sync::LazyLock;
    static EXTRA: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)(?-u:\b)(?:auto_increment|autoincrement|identity|generated)(?-u:\b)").unwrap()
    });
    static NEXTVAL: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)(?-u:\b)nextval\s*\(").unwrap());
    // `usesSyntheticRowIdKey(db, [name])`, then the Neo4j element id test that follows it (`:1277-1278`).
    let synthetic = uses_synthetic_row_id_key(database_type, &[column_name.to_owned()], None)
        || (database_type == Some(DatabaseType::Neo4j) && column_name == DBX_NEO4J_ELEMENT_ID_COLUMN);
    synthetic || EXTRA.is_match(extra.unwrap_or("")) || NEXTVAL.is_match(column_default.unwrap_or(""))
}

/// One pending new row (`newRows[i]` + `newRowMeta[i]`).
#[derive(Clone, Debug, PartialEq)]
pub struct NewRow {
    /// Stable per-row token (> 0) that survives removal of other pending rows.
    pub token: u32,
    pub values: Vec<Value>,
    /// Columns whose values differ from the cloned source row (`editedColumns`).
    pub edited: BTreeSet<u16>,
    /// Display placement; `None` appends at the end of the result.
    pub placement: Option<Placement>,
    /// Source result row of a cloned pending row (`sourceIndex`).
    pub source: Option<u32>,
}

/// `isBlankNewRow` for one cell (`UE:1175`): NULL or whitespace only.
pub fn is_blank_value(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.trim().is_empty(),
        _ => false,
    }
}

/// What undo / redo snapshots: the overlay, never the rows.
#[derive(Clone, Debug, Default, PartialEq)]
struct Overlay {
    dirty: BTreeMap<u32, BTreeMap<u16, Value>>,
    new_rows: Vec<NewRow>,
    deleted: BTreeSet<u32>,
}

/// Pending changes of one result.
#[derive(Debug)]
pub struct PendingChanges {
    cur: Overlay,
    undo: Vec<Overlay>,
    redo: Vec<Overlay>,
    next_token: u32,
    generation: u64,
    /// `Some(pushed)` inside [`PendingChanges::batch`]: whether its one undo snapshot is taken.
    batch: Option<bool>,
}

impl Default for PendingChanges {
    fn default() -> Self {
        Self { cur: Overlay::default(), undo: Vec::new(), redo: Vec::new(), next_token: 1, generation: 0, batch: None }
    }
}

impl PendingChanges {
    pub fn new() -> Self {
        Self::default()
    }

    /// `pendingChangesVersion`: bumps on every change, undo, redo and discard. A save error shown
    /// for an older generation is stale (`touchPendingChanges` clears `saveError`).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn touch(&mut self) {
        self.generation += 1;
    }

    /// `pushUndoSnapshot`, or the batch's single snapshot.
    fn record(&mut self) {
        if let Some(pushed) = self.batch.as_mut() {
            if *pushed {
                return;
            }
            *pushed = true;
        }
        let keep = MAX_PENDING_CHANGES_HISTORY - 1;
        if self.undo.len() > keep {
            self.undo.drain(..self.undo.len() - keep);
        }
        self.undo.push(self.cur.clone());
        self.redo.clear();
    }

    /// Runs `f` as one undoable change (`beginBatch` / `commitBatch`): the first mutation inside
    /// takes the only undo snapshot.
    pub fn batch<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        if self.batch.is_some() {
            return f(self);
        }
        self.batch = Some(false);
        let result = f(self);
        self.batch = None;
        result
    }

    fn allocate_token(&mut self) -> u32 {
        let token = self.next_token;
        self.next_token += 1;
        token
    }

    fn new_index(&self, token: u32) -> Option<usize> {
        self.cur.new_rows.iter().position(|row| row.token == token)
    }

    // ---------- cell edits ----------

    /// `applyCellValue` for an existing or new row, after coercion.
    ///
    /// For a source row `original` is the loaded value: setting a value equal to it removes the
    /// dirty entry. For a new row the current value is the row's own; `original` is only the
    /// baseline of the cloned source cell (it feeds `edited`) and is ignored for a row without a
    /// source. The caller checks that the column is editable and that an existing row may be edited.
    pub fn set_cell(&mut self, row: RowRef, col: usize, value: Value, original: &Value) {
        let Ok(col) = u16::try_from(col) else { return };
        match row {
            RowRef::New(token) => {
                let Some(index) = self.new_index(token) else { return };
                let Some(current) = self.cur.new_rows[index].values.get(usize::from(col)) else { return };
                if values_equal(&value, current) {
                    return;
                }
                self.record();
                let target = &mut self.cur.new_rows[index];
                update_edited(target, col, &value, original);
                target.values[usize::from(col)] = value;
            }
            RowRef::Source(index) => {
                let pending = self.cur.dirty.get(&index).and_then(|changes| changes.get(&col));
                let current = pending.unwrap_or(original);
                if values_equal(&value, current) {
                    return;
                }
                let had_pending = pending.is_some();
                if !values_equal(&value, original) {
                    self.record();
                    self.cur.dirty.entry(index).or_default().insert(col, value);
                } else if had_pending {
                    self.record();
                    self.remove_dirty(index, col);
                }
            }
        }
        self.touch();
    }

    fn remove_dirty(&mut self, index: u32, col: u16) {
        if let Some(changes) = self.cur.dirty.get_mut(&index) {
            changes.remove(&col);
            if changes.is_empty() {
                self.cur.dirty.remove(&index);
            }
        }
    }

    /// `restoreCellValue` (`:1059`): a source cell goes back to its loaded value; a new row's cell
    /// goes back to NULL (`original` is the clone baseline, as in [`PendingChanges::set_cell`]).
    pub fn restore_cell(&mut self, row: RowRef, col: usize, original: &Value) {
        let Ok(col) = u16::try_from(col) else { return };
        match row {
            RowRef::New(token) => {
                let Some(index) = self.new_index(token) else { return };
                if self.cur.new_rows[index].values.get(usize::from(col)).is_none_or(Value::is_null) {
                    return;
                }
                self.record();
                let target = &mut self.cur.new_rows[index];
                update_edited(target, col, &Value::Null, original);
                target.values[usize::from(col)] = Value::Null;
            }
            RowRef::Source(index) => {
                if !self.cur.dirty.get(&index).is_some_and(|changes| changes.contains_key(&col)) {
                    return;
                }
                self.record();
                self.remove_dirty(index, col);
            }
        }
        self.touch();
    }

    /// Sets NULL over a selection as one undoable change (`setSelectionNull` applies `null` to each
    /// editable cell in a batch). `originals(row, col)` is the loaded value (source rows) or the
    /// clone baseline (new rows).
    pub fn set_null(&mut self, cells: &[(RowRef, usize)], originals: &dyn Fn(RowRef, usize) -> Value) {
        self.batch(|pending| {
            for &(row, col) in cells {
                let original = originals(row, col);
                pending.set_cell(row, col, Value::Null, &original);
            }
        });
    }

    // ---------- rows ----------

    /// `addRow` / `addRows`: `count` blank rows of `column_count` NULLs (capped at 1000), one undo
    /// step. Returns the first inserted row, or `None` for a count of 0.
    pub fn add_rows(&mut self, count: usize, placement: Option<Placement>, column_count: usize) -> Option<RowRef> {
        if count == 0 {
            return None;
        }
        let count = count.min(DATA_GRID_MAX_BATCH_INSERT_ROWS);
        self.record();
        let mut first = None;
        for _ in 0..count {
            let token = self.allocate_token();
            first.get_or_insert(token);
            self.cur.new_rows.push(NewRow {
                token,
                values: vec![Value::Null; column_count],
                edited: BTreeSet::new(),
                placement,
                source: None,
            });
        }
        self.touch();
        first.map(RowRef::New)
    }

    /// The tokens of the blank pending rows that follow `token` in creation order, `token` first,
    /// up to `limit` (`reusableNewRowCount`, `UE:1204-1210`): a blank row is all NULL or whitespace.
    pub fn blank_new_row_run(&self, token: u32, limit: usize) -> Vec<u32> {
        let Some(start) = self.new_index(token) else { return Vec::new() };
        self.cur.new_rows[start..]
            .iter()
            .take(limit)
            .take_while(|row| row.values.iter().all(is_blank_value))
            .map(|row| row.token)
            .collect()
    }

    /// `appendPastedRowsToNewRow`'s write (`UE:1233-1252`): pasted `rows` (each a list of
    /// `(column, value)`) replace the blank run that starts at `token` and the rows beyond the run
    /// are inserted right after it, keeping no placement. One undo step. A reused row keeps its
    /// token and placement. Returns how many rows were laid down.
    pub fn fill_new_rows(&mut self, token: u32, rows: Vec<Vec<(usize, Value)>>, column_count: usize) -> usize {
        let Some(start) = self.new_index(token) else { return 0 };
        let reusable = self.blank_new_row_run(token, rows.len()).len();
        self.record();
        let count = rows.len();
        let mut extra = Vec::new();
        for (offset, cells) in rows.into_iter().enumerate() {
            if offset < reusable {
                let target = &mut self.cur.new_rows[start + offset];
                for (col, value) in cells {
                    if let Some(slot) = target.values.get_mut(col) {
                        *slot = value;
                    }
                }
            } else {
                let mut values = vec![Value::Null; column_count];
                for (col, value) in cells {
                    if let Some(slot) = values.get_mut(col) {
                        *slot = value;
                    }
                }
                let token = self.allocate_token();
                extra.push(NewRow { token, values, edited: BTreeSet::new(), placement: None, source: None });
            }
        }
        let at = start + reusable;
        self.cur.new_rows.splice(at..at, extra);
        self.touch();
        count
    }

    /// `applyDeleteRows`: pending new rows are removed outright; existing rows are staged (their
    /// dirty cells are dropped). Unknown rows are ignored; one undo step if anything changed.
    pub fn delete_rows(&mut self, rows: &[RowRef]) {
        let new_tokens: BTreeSet<u32> = rows
            .iter()
            .filter_map(|row| match row {
                RowRef::New(token) if self.new_index(*token).is_some() => Some(*token),
                _ => None,
            })
            .collect();
        let sources: BTreeSet<u32> = rows
            .iter()
            .filter_map(|row| match row {
                RowRef::Source(index) => Some(*index),
                RowRef::New(_) => None,
            })
            .collect();
        if new_tokens.is_empty() && sources.is_empty() {
            return;
        }
        self.record();
        if !new_tokens.is_empty() {
            self.cur.new_rows.retain(|row| !new_tokens.contains(&row.token));
        }
        for index in sources {
            self.cur.dirty.remove(&index);
            self.cur.deleted.insert(index);
        }
        self.touch();
    }

    /// `restoreRows`: un-stages deleted source rows (their dropped edits do not come back).
    pub fn restore_rows(&mut self, rows: &[RowRef]) {
        let restorable: Vec<u32> = rows
            .iter()
            .filter_map(|row| match row {
                RowRef::Source(index) if self.cur.deleted.contains(index) => Some(*index),
                _ => None,
            })
            .collect();
        if restorable.is_empty() {
            return;
        }
        self.record();
        for index in restorable {
            self.cur.deleted.remove(&index);
        }
        self.touch();
    }

    /// `cloneRow` / `cloneRows` (`:1284`, `:1307`): copies the displayed values of `rows` into new
    /// rows placed below their originals, as one undo step. Returns the first cloned row.
    ///
    /// - `source(row)` is the displayed row (dirty values applied, large values resolved).
    /// - `cleared[col]` marks the generated columns to NULL ([`should_clear_cloned_column`]).
    /// - `baseline(source_index, col)` is the loaded value, to work out which cloned columns differ
    ///   from the original (`editedColumns`).
    pub fn clone_rows(
        &mut self,
        rows: &[RowRef],
        source: &dyn Fn(RowRef) -> Vec<Value>,
        cleared: &[bool],
        baseline: &dyn Fn(u32, usize) -> Value,
    ) -> Option<RowRef> {
        let items: Vec<RowRef> = rows
            .iter()
            .copied()
            .filter(|row| match row {
                RowRef::New(token) => self.new_index(*token).is_some(),
                RowRef::Source(_) => true,
            })
            .collect();
        if items.is_empty() {
            return None;
        }
        self.record();
        let mut first = None;
        for item in items {
            let values: Vec<Value> = source(item)
                .into_iter()
                .enumerate()
                .map(|(col, value)| if cleared.get(col).copied().unwrap_or(false) { Value::Null } else { value })
                .collect();
            let (source_index, mut edited, placement) = match item {
                RowRef::Source(index) => {
                    let edited =
                        self.cur.dirty.get(&index).map(|changes| changes.keys().copied().collect()).unwrap_or_default();
                    (Some(index), edited, Some(Placement::below_source(index)))
                }
                RowRef::New(token) => {
                    let inherited = &self.cur.new_rows[self.new_index(token).unwrap_or_default()];
                    (inherited.source, inherited.edited.clone(), Some(Placement::below_new(inherited.token)))
                }
            };
            if let Some(source_index) = source_index {
                for (col, value) in values.iter().enumerate() {
                    if !values_equal(value, &baseline(source_index, col)) {
                        if let Ok(col) = u16::try_from(col) {
                            edited.insert(col);
                        }
                    }
                }
            }
            let token = self.allocate_token();
            first.get_or_insert(token);
            self.cur.new_rows.push(NewRow { token, values, edited, placement, source: source_index });
        }
        self.touch();
        first.map(RowRef::New)
    }

    // ---------- history ----------

    /// `undoPendingChange`.
    pub fn undo(&mut self) -> bool {
        let Some(snapshot) = self.undo.pop() else { return false };
        self.redo.push(self.cur.clone());
        self.restore(snapshot);
        true
    }

    /// `redoPendingChange`.
    pub fn redo(&mut self) -> bool {
        let Some(snapshot) = self.redo.pop() else { return false };
        self.undo.push(self.cur.clone());
        self.restore(snapshot);
        true
    }

    /// `restorePendingChangesSnapshot`: token allocation resumes past the restored maximum.
    fn restore(&mut self, snapshot: Overlay) {
        self.next_token = snapshot.new_rows.iter().map(|row| row.token).max().map_or(1, |max| max + 1);
        self.cur = snapshot;
        self.touch();
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// `discardChanges` (`:2017-2029`), also what a result identity change does
    /// (`dataGridRowsIdentityChanged`, `:2034-2046`): all pending changes and the history go.
    pub fn discard(&mut self) {
        self.cur = Overlay::default();
        self.undo.clear();
        self.redo.clear();
        self.touch();
    }

    /// The watcher of `useDataGridEditor.ts:2034-2046`: discards everything when the rows changed
    /// identity ([`rows_identity_changed`]). Returns whether it discarded.
    pub fn discard_if_rows_changed(
        &mut self,
        previous: Option<&Arc<CompactResult>>,
        next: &Arc<CompactResult>,
        appended_from_row_count: Option<usize>,
    ) -> bool {
        let changed = rows_identity_changed(previous, next, appended_from_row_count);
        if changed {
            self.discard();
        }
        changed
    }

    // ---------- queries ----------

    /// `pendingChangeCount`: dirty rows + new rows + deleted rows.
    pub fn count(&self) -> usize {
        self.cur.dirty.len() + self.cur.new_rows.len() + self.cur.deleted.len()
    }

    /// The current overlay alone (changed cells, pending rows, deleted rows) without the undo
    /// history, so a background copy / search can read the edited values: it holds only what the
    /// user changed, never the rows of the result.
    pub fn overlay_copy(&self) -> PendingChanges {
        PendingChanges { cur: self.cur.clone(), next_token: self.next_token, ..PendingChanges::default() }
    }

    /// `!hasPendingChanges`.
    pub fn is_empty(&self) -> bool {
        self.count() == 0
    }

    pub fn status(&self, row: RowRef) -> RowStatus {
        match row {
            RowRef::New(_) => RowStatus::New,
            RowRef::Source(index) if self.cur.deleted.contains(&index) => RowStatus::Deleted,
            RowRef::Source(index) if self.cur.dirty.contains_key(&index) => RowStatus::Edited,
            RowRef::Source(_) => RowStatus::Clean,
        }
    }

    /// The pending value: a dirty cell's new value, or a new row's value. `None` for an untouched
    /// source cell (read the result).
    pub fn value(&self, row: RowRef, col: usize) -> Option<&Value> {
        match row {
            RowRef::Source(index) => self.cur.dirty.get(&index)?.get(&u16::try_from(col).ok()?),
            RowRef::New(token) => self.cur.new_rows.get(self.new_index(token)?)?.values.get(col),
        }
    }

    /// Whether the cell is highlighted as dirty. New rows are not (`isDirtyCol` is all false).
    pub fn is_dirty(&self, row: RowRef, col: usize) -> bool {
        match row {
            RowRef::Source(index) => u16::try_from(col)
                .is_ok_and(|col| self.cur.dirty.get(&index).is_some_and(|changes| changes.contains_key(&col))),
            RowRef::New(_) => false,
        }
    }

    /// The dirty cells of one source row, in column order.
    pub fn dirty_cells(&self, index: u32) -> impl Iterator<Item = (usize, &Value)> {
        self.cur
            .dirty
            .get(&index)
            .into_iter()
            .flat_map(|changes| changes.iter().map(|(col, value)| (usize::from(*col), value)))
    }

    /// Every dirty source row, ascending.
    pub fn dirty_rows(&self) -> impl Iterator<Item = (u32, &BTreeMap<u16, Value>)> {
        self.cur.dirty.iter().map(|(index, changes)| (*index, changes))
    }

    pub fn dirty_row_count(&self) -> usize {
        self.cur.dirty.len()
    }

    pub fn deleted(&self) -> &BTreeSet<u32> {
        &self.cur.deleted
    }

    pub fn is_deleted(&self, index: u32) -> bool {
        self.cur.deleted.contains(&index)
    }

    /// The pending new rows in creation order.
    pub fn new_rows(&self) -> &[NewRow] {
        &self.cur.new_rows
    }

    pub fn new_row(&self, token: u32) -> Option<&NewRow> {
        self.cur.new_rows.get(self.new_index(token)?)
    }

    /// The `RowRef` of the `index`th pending new row.
    pub fn new_row_ref(&self, index: usize) -> Option<RowRef> {
        self.cur.new_rows.get(index).map(|row| RowRef::New(row.token))
    }

    /// The source row a pending new row was cloned from, if any (its baseline for `set_cell`).
    pub fn clone_source(&self, row: RowRef) -> Option<u32> {
        match row {
            RowRef::New(token) => self.new_row(token)?.source,
            RowRef::Source(_) => None,
        }
    }

    /// The display order (`displayRowRefs`, `DataGrid.vue:4336-4385`, without the local column
    /// filters and the quick-entry draft): the pending rows merged into `source_order` by their
    /// placement, then the status filter. `None` means identity: no new rows and no status filter,
    /// so display index = source index.
    pub fn display_rows<'a>(
        &self,
        source_order: &dyn Fn() -> Box<dyn Iterator<Item = u32> + 'a>,
        filter: RowStatusFilter,
    ) -> Option<Vec<RowRef>> {
        if self.cur.new_rows.is_empty() && filter == RowStatusFilter::All {
            return None;
        }
        let meta: Vec<(u32, Option<Placement>)> =
            self.cur.new_rows.iter().map(|row| (row.token, row.placement)).collect();
        let ordered = build_ordered_rows(source_order(), &meta, self.cur.new_rows.len());
        let mut rows = Vec::with_capacity(ordered.len());
        for entry in ordered {
            match entry {
                OrderedEntry::Source(index) => {
                    let row = RowRef::Source(index);
                    if matches_row_status_filter(self.status(row), filter) {
                        rows.push(row);
                    }
                }
                OrderedEntry::New(index) => {
                    if matches_row_status_filter(RowStatus::New, filter) {
                        rows.push(RowRef::New(self.cur.new_rows[index].token));
                    }
                }
            }
        }
        Some(rows)
    }
}

/// `updateClonedRowEditedColumns`: a cloned row tracks which columns differ from its source.
fn update_edited(row: &mut NewRow, col: u16, value: &Value, baseline: &Value) {
    if row.source.is_none() {
        return;
    }
    if values_equal(value, baseline) {
        row.edited.remove(&col);
    } else {
        row.edited.insert(col);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn original(rows: &[Vec<Value>]) -> impl Fn(u32, usize) -> Value + '_ {
        move |row, col| rows[row as usize][col].clone()
    }

    #[test]
    fn fill_new_rows_reuses_the_blank_run_and_adds_the_rest() {
        let mut pending = PendingChanges::new();
        let first = pending.add_rows(2, None, 2).expect("rows");
        let RowRef::New(first_token) = first else { panic!("a new row") };
        let rows = vec![
            vec![(0, json!(1)), (1, json!("a"))],
            vec![(0, json!(2)), (1, json!("b"))],
            vec![(0, json!(3)), (1, json!("c"))],
        ];
        assert_eq!(pending.blank_new_row_run(first_token, 3).len(), 2);
        assert_eq!(pending.fill_new_rows(first_token, rows, 2), 3);
        let values: Vec<Value> = pending.new_rows().iter().map(|row| row.values[1].clone()).collect();
        assert_eq!(values, [json!("a"), json!("b"), json!("c")]);
        // The first two rows were reused (same tokens); the third is new.
        assert_eq!(pending.new_rows()[0].token, first_token);
        assert_eq!(pending.new_rows().len(), 3);
        // One undo step undoes the whole paste.
        assert!(pending.undo());
        assert_eq!(pending.new_rows().len(), 2);
        assert!(pending.new_rows().iter().all(|row| row.values.iter().all(is_blank_value)));
    }

    #[test]
    fn edit_back_to_original_clears_dirty() {
        let mut pending = PendingChanges::new();
        pending.set_cell(RowRef::Source(0), 1, json!("z"), &json!("a"));
        assert_eq!(pending.count(), 1);
        assert!(pending.is_dirty(RowRef::Source(0), 1));
        pending.set_cell(RowRef::Source(0), 1, json!("a"), &json!("a"));
        assert!(pending.is_empty());
        assert_eq!(pending.status(RowRef::Source(0)), RowStatus::Clean);
        // The undo stack still holds both steps.
        assert!(pending.undo());
        assert_eq!(pending.value(RowRef::Source(0), 1), Some(&json!("z")));
    }

    #[test]
    fn same_value_is_a_no_op_and_numbers_compare_by_value() {
        let mut pending = PendingChanges::new();
        pending.set_cell(RowRef::Source(0), 2, json!(20.0), &json!(20));
        assert!(pending.is_empty());
        assert!(!pending.can_undo());
    }

    #[test]
    fn delete_new_row_removes_it() {
        let mut pending = PendingChanges::new();
        let first = pending.add_rows(1, None, 3).unwrap();
        pending.add_rows(1, None, 3);
        pending.delete_rows(&[first]);
        assert_eq!(pending.new_rows().len(), 1);
        assert_eq!(pending.new_rows()[0].token, 2);
        assert!(pending.deleted().is_empty());
    }

    #[test]
    fn delete_existing_row_stages_it_and_drops_its_edits() {
        let mut pending = PendingChanges::new();
        pending.set_cell(RowRef::Source(1), 0, json!("x"), &json!("y"));
        pending.delete_rows(&[RowRef::Source(1)]);
        assert_eq!(pending.status(RowRef::Source(1)), RowStatus::Deleted);
        assert_eq!(pending.value(RowRef::Source(1), 0), None);
        assert_eq!(pending.count(), 1);
        pending.restore_rows(&[RowRef::Source(1)]);
        assert_eq!(pending.status(RowRef::Source(1)), RowStatus::Clean);
        assert!(pending.is_empty());
    }

    #[test]
    fn insert_multiple_caps_at_1000() {
        let mut pending = PendingChanges::new();
        pending.add_rows(1500, None, 2);
        assert_eq!(pending.new_rows().len(), 1000);
        assert_eq!(pending.add_rows(0, None, 2), None);
    }

    #[test]
    fn undo_redo_round_trip() {
        let rows = vec![vec![json!(1), json!("a")], vec![json!(2), json!("b")], vec![json!(3), json!("c")]];
        let base = original(&rows);
        let mut pending = PendingChanges::new();
        pending.set_cell(RowRef::Source(0), 1, json!("z"), &json!("a"));
        pending.add_rows(1, None, 2);
        pending.delete_rows(&[RowRef::Source(2)]);
        pending.clone_rows(
            &[RowRef::Source(1)],
            &|row| match row {
                RowRef::Source(i) => rows[i as usize].clone(),
                RowRef::New(_) => unreachable!(),
            },
            &[true, false],
            &base,
        );
        pending.set_null(&[(RowRef::Source(1), 1)], &|row, col| match row {
            RowRef::Source(i) => rows[i as usize][col].clone(),
            RowRef::New(_) => Value::Null,
        });
        let full = (pending.count(), pending.new_rows().len(), pending.deleted().len());
        assert_eq!(full, (4 + 1, 2, 1));
        // Undo every step, back to empty; redo every step, back to the same state.
        let mut undone = 0;
        while pending.undo() {
            undone += 1;
        }
        assert_eq!(undone, 5);
        assert!(pending.is_empty());
        assert!(!pending.can_undo() && pending.can_redo());
        while pending.redo() {}
        assert_eq!((pending.count(), pending.new_rows().len(), pending.deleted().len()), full);
        assert_eq!(pending.value(RowRef::Source(0), 1), Some(&json!("z")));
        assert_eq!(pending.value(RowRef::Source(1), 1), Some(&Value::Null));
    }

    #[test]
    fn an_edit_after_undo_drops_redo() {
        let mut pending = PendingChanges::new();
        pending.set_cell(RowRef::Source(0), 1, json!("z"), &json!("a"));
        pending.undo();
        assert!(pending.can_redo());
        pending.set_cell(RowRef::Source(1), 1, json!("y"), &json!("b"));
        assert!(!pending.can_redo());
    }

    #[test]
    fn history_is_capped() {
        let mut pending = PendingChanges::new();
        for i in 0..150u32 {
            pending.set_cell(RowRef::Source(i), 0, json!(1), &json!(0));
        }
        let mut undone = 0;
        while pending.undo() {
            undone += 1;
        }
        assert_eq!(undone, MAX_PENDING_CHANGES_HISTORY);
    }

    #[test]
    fn set_null_is_one_undo_step() {
        let mut pending = PendingChanges::new();
        pending.set_null(&[(RowRef::Source(0), 0), (RowRef::Source(1), 0), (RowRef::Source(2), 0)], &|_, _| json!("x"));
        assert_eq!(pending.count(), 3);
        assert!(pending.undo());
        assert!(pending.is_empty());
        assert!(!pending.can_undo());
    }

    #[test]
    fn discard_clears_everything_but_keeps_token_allocation() {
        let mut pending = PendingChanges::new();
        pending.add_rows(2, None, 1);
        pending.discard();
        assert!(pending.is_empty() && !pending.can_undo() && !pending.can_redo());
        assert_eq!(pending.add_rows(1, None, 1), Some(RowRef::New(3)));
    }

    #[test]
    fn clone_below_the_source_and_clear_generated_columns() {
        let rows = vec![vec![json!(1), json!("a")]];
        let base = original(&rows);
        let mut pending = PendingChanges::new();
        let cloned = pending.clone_rows(&[RowRef::Source(0)], &|_| rows[0].clone(), &[true, false], &base).unwrap();
        let row = pending
            .new_row(match cloned {
                RowRef::New(t) => t,
                _ => unreachable!(),
            })
            .unwrap();
        assert_eq!(row.values, vec![Value::Null, json!("a")]);
        assert_eq!(row.edited, BTreeSet::from([0]));
        assert_eq!(row.placement, Some(Placement::below_source(0)));
        assert_eq!(row.source, Some(0));
    }

    #[test]
    fn display_rows_identity_when_clean() {
        let pending = PendingChanges::new();
        assert!(pending.display_rows(&|| Box::new(0..3u32), RowStatusFilter::All).is_none());
        // A status filter alone still builds a list.
        assert_eq!(pending.display_rows(&|| Box::new(0..3u32), RowStatusFilter::Edited), Some(Vec::new()));
    }

    #[test]
    fn display_rows_place_new_rows_and_apply_the_filter() {
        let mut pending = PendingChanges::new();
        pending.add_rows(1, Some(Placement::below_source(0)), 1);
        pending.set_cell(RowRef::Source(2), 0, json!(1), &json!(0));
        let all = pending.display_rows(&|| Box::new(0..3u32), RowStatusFilter::All).unwrap();
        assert_eq!(all, vec![RowRef::Source(0), RowRef::New(1), RowRef::Source(1), RowRef::Source(2)]);
        let changed = pending.display_rows(&|| Box::new(0..3u32), RowStatusFilter::Changed).unwrap();
        assert_eq!(changed, vec![RowRef::New(1), RowRef::Source(2)]);
    }

    #[test]
    fn filter_after_adding_a_row() {
        assert_eq!(row_status_filter_after_adding_row(RowStatusFilter::Edited), RowStatusFilter::All);
        assert_eq!(row_status_filter_after_adding_row(RowStatusFilter::Changed), RowStatusFilter::Changed);
    }
}
