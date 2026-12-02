//! Column order, visibility, freezing and widths for one result, mirrored from
//! `composables/useDataGridColumnLayout.ts` (`useDataGridColumnLayoutState`) and the pure
//! helpers in `lib/dataGrid/dataGridColumnOrder.ts` and `dataGridColumnVisibility.ts`.
//!
//! Every result column is displayable: dbx-core results carry no `hidden_column_indexes`
//! and `isHiddenGridColumn` only hides table-data row-id columns (P2.6 table tabs).

use std::collections::{BTreeSet, HashMap, HashSet};

use super::compact::{CellRef, CompactResult};
use super::layout_store::StoredLayout;
use super::widths::COL_MIN_WIDTH;

/// `uniqueDataGridColumnOrderKeys` (`dataGridColumnOrder.ts:1-9`): the source column (an
/// empty string stands for `undefined`), else the name, else `#<n>`, then NUL and the
/// occurrence count of that base.
pub fn column_order_keys(columns: &[String], source_columns: &[String]) -> Vec<String> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    columns
        .iter()
        .enumerate()
        .map(|(index, column)| {
            let source = source_columns.get(index).map_or("", String::as_str);
            let base = if !source.is_empty() {
                source.to_string()
            } else if !column.is_empty() {
                column.clone()
            } else {
                format!("#{}", index + 1)
            };
            let count = counts.entry(base.clone()).or_insert(0);
            let key = format!("{base}\0{count}");
            *count += 1;
            key
        })
        .collect()
}

/// `orderedColumnIndexes` over all `0..keys.len()` columns.
pub(crate) fn ordered_indexes(keys: &[String], ordered_keys: &[String]) -> Vec<usize> {
    let index_by_key: HashMap<&str, usize> = keys.iter().enumerate().map(|(i, key)| (key.as_str(), i)).collect();
    let mut used = vec![false; keys.len()];
    let mut ordered = Vec::with_capacity(keys.len());
    for key in ordered_keys {
        if let Some(&index) = index_by_key.get(key.as_str()) {
            if !used[index] {
                used[index] = true;
                ordered.push(index);
            }
        }
    }
    ordered.extend((0..keys.len()).filter(|index| !used[*index]));
    ordered
}

/// `moveVisibleColumnIndex` (`dataGridColumnOrder.ts:35-58`).
fn move_visible_index(ordered: &[usize], hidden: &BTreeSet<usize>, from: usize, to: usize) -> Vec<usize> {
    let visible: Vec<usize> = ordered.iter().copied().filter(|index| !hidden.contains(index)).collect();
    let Some(&source) = visible.get(from) else {
        return ordered.to_vec();
    };
    let mut next: Vec<usize> = ordered.iter().copied().filter(|index| *index != source).collect();
    let visible_without: Vec<usize> = visible.iter().copied().filter(|index| *index != source).collect();
    let target = to.min(visible_without.len());
    if from == target {
        return ordered.to_vec();
    }
    if target >= visible_without.len() {
        let insert_after = match visible_without.last() {
            Some(last) => next.iter().position(|index| index == last).map_or(-1, |p| p as isize),
            None => next.len() as isize - 1,
        };
        next.insert((insert_after + 1) as usize, source);
        return next;
    }
    let target_index = visible_without[target];
    match next.iter().position(|index| *index == target_index) {
        Some(position) => {
            next.insert(position, source);
            next
        }
        None => ordered.to_vec(),
    }
}

/// `mergeUnavailableColumnOrderKeys` (`dataGridColumnOrder.ts:73-100`): saved keys of
/// columns the result lacks stay anchored after the current key that preceded them.
fn merge_unavailable_keys(current: &[String], previous: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let current: Vec<&String> = current.iter().filter(|key| seen.insert(key.as_str())).collect();
    let current_set: HashSet<&str> = current.iter().map(|key| key.as_str()).collect();
    let mut before: Vec<&String> = Vec::new();
    let mut after: HashMap<&str, Vec<&String>> = HashMap::new();
    let mut preceding: Option<&str> = None;
    for key in previous {
        if current_set.contains(key.as_str()) {
            preceding = Some(key);
            continue;
        }
        let list = match preceding {
            None => &mut before,
            Some(anchor) => after.entry(anchor).or_default(),
        };
        if !list.contains(&key) {
            list.push(key);
        }
    }
    let mut merged: Vec<String> = before.into_iter().cloned().collect();
    for key in current {
        merged.push(key.clone());
        if let Some(anchored) = after.get(key.as_str()) {
            merged.extend(anchored.iter().map(|k| (*k).clone()));
        }
    }
    merged
}

/// `allNullColumnIndexes` (`dataGridColumnVisibility.ts:76-94`), as one flag per column:
/// a column is all-NULL when the result has rows and every row holds `null` there (a short
/// row's missing cell is not `null`). Computed on demand; it scans the rows once.
pub fn all_null_columns(result: &CompactResult) -> Vec<bool> {
    let columns = result.columns.len();
    let mut flags = vec![false; columns];
    if result.rows.is_empty() {
        return flags;
    }
    let mut candidates: Vec<usize> = (0..columns).collect();
    // One pass over each row's cells; a cell past a short row's end stays `false`.
    let mut is_null = vec![false; columns];
    for row in result.rows.iter_rows() {
        is_null.fill(false);
        for (column, cell) in row.take(columns).enumerate() {
            is_null[column] = cell == CellRef::Null;
        }
        candidates.retain(|column| is_null[*column]);
        if candidates.is_empty() {
            return flags;
        }
    }
    for column in candidates {
        flags[column] = true;
    }
    flags
}

/// The layout state of one result's columns. Indexes are result column indexes unless a
/// name says "display" (an index into [`ColumnModel::visible`]).
#[derive(Clone, Debug, PartialEq)]
pub struct ColumnModel {
    /// Column order keys; `#<n>` placeholders until [`ColumnModel::apply_layout`] sets them.
    keys: Vec<String>,
    /// `orderedDisplayableColumnIndexes`
    order: Vec<usize>,
    /// `hiddenColumnIndexes`, including the auto-hidden ones.
    hidden: BTreeSet<usize>,
    /// `autoHiddenNullColumnIndexes`
    auto_hidden: BTreeSet<usize>,
    /// `frozenColumnCount`
    frozen: usize,
    widths: Vec<f32>,
    user_sized: Vec<bool>,
    /// `visibleColumnIndexes`, kept in step with `order` and `hidden`.
    visible: Vec<usize>,
    /// `persistedColumnOrderKeys`
    persisted_order: Vec<String>,
    /// `persistedHiddenColumnKeys`
    persisted_hidden: Vec<String>,
    /// The all-NULL flags last applied, re-applied when the layout is reloaded.
    all_null: Vec<bool>,
    /// `nullColumnsHidden`
    null_hidden: bool,
    /// `columnOrderSnapshotBeforeFreeze`: the order keys before "Freeze Selected Columns".
    order_before_freeze: Option<Vec<String>>,
}

impl ColumnModel {
    pub fn new(column_count: usize) -> Self {
        let mut model = Self {
            keys: (0..column_count).map(|index| format!("#{}\0{}", index + 1, 0)).collect(),
            order: (0..column_count).collect(),
            hidden: BTreeSet::new(),
            auto_hidden: BTreeSet::new(),
            frozen: 0,
            widths: vec![COL_MIN_WIDTH; column_count],
            user_sized: vec![false; column_count],
            visible: Vec::new(),
            persisted_order: Vec::new(),
            persisted_hidden: Vec::new(),
            all_null: vec![false; column_count],
            null_hidden: false,
            order_before_freeze: None,
        };
        model.refresh_visible();
        model
    }

    pub fn column_count(&self) -> usize {
        self.order.len()
    }

    /// Display index → result column index. When every column is hidden, all of them show
    /// (`visibleColumnIndexesForFilter`).
    pub fn visible(&self) -> &[usize] {
        &self.visible
    }

    /// Every column in display order, hidden ones included (the column layout menu).
    pub fn order(&self) -> &[usize] {
        &self.order
    }

    pub fn is_hidden(&self, col: usize) -> bool {
        self.hidden.contains(&col)
    }

    pub fn is_auto_hidden(&self, col: usize) -> bool {
        self.auto_hidden.contains(&col)
    }

    /// `hasCustomColumnOrder`
    pub fn has_custom_order(&self) -> bool {
        self.order.iter().enumerate().any(|(position, index)| position != *index)
    }

    pub fn null_columns_hidden(&self) -> bool {
        self.null_hidden
    }

    fn refresh_visible(&mut self) {
        let visible: Vec<usize> = self.order.iter().copied().filter(|index| !self.hidden.contains(index)).collect();
        self.visible = if visible.is_empty() { self.order.clone() } else { visible };
        // The `visibleColumnIndexes.length` watcher (`:382-388`).
        self.frozen = self.frozen.min(self.visible.len());
    }

    /// `persistHiddenColumnKeys` (`:200-205`): saved keys of absent columns stay, then the
    /// manually hidden keys in column order.
    fn persist_hidden(&mut self) {
        let current: HashSet<&str> = self.keys.iter().map(String::as_str).collect();
        let mut next: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        let unavailable = self.persisted_hidden.iter().filter(|key| !current.contains(key.as_str()));
        let manual = (0..self.keys.len())
            .filter(|index| self.hidden.contains(index) && !self.auto_hidden.contains(index))
            .map(|index| &self.keys[index]);
        for key in unavailable.chain(manual) {
            if seen.insert(key.as_str()) {
                next.push(key.clone());
            }
        }
        self.persisted_hidden = next;
    }

    /// Hides or shows one column (`toggleColumnVisibility` / `showColumn`). The last
    /// visible column cannot be hidden (`nextHiddenColumnIndexes`).
    pub fn set_hidden(&mut self, col: usize, hidden: bool) {
        if col >= self.column_count() || self.hidden.contains(&col) == hidden {
            return;
        }
        if hidden {
            if self.column_count() - self.hidden.len() <= 1 {
                return;
            }
            self.hidden.insert(col);
        } else {
            self.hidden.remove(&col);
            self.auto_hidden.remove(&col);
        }
        self.persist_hidden();
        self.refresh_visible();
    }

    /// `invertColumnVisibility`: the visible columns become hidden; if that is every
    /// column, the first stays visible.
    pub fn invert_hidden(&mut self) {
        let count = self.column_count();
        let next: BTreeSet<usize> = (0..count).filter(|index| !self.hidden.contains(index)).collect();
        self.hidden = next;
        if self.hidden.len() == count && count > 0 {
            self.hidden.remove(&0);
        }
        self.auto_hidden.clear();
        self.persist_hidden();
        self.refresh_visible();
    }

    /// `showAllColumns`
    pub fn show_all(&mut self) {
        self.hidden.clear();
        self.auto_hidden.clear();
        self.persisted_hidden.clear();
        self.refresh_visible();
    }

    /// `persistColumnOrder` (`:301-320`).
    fn set_order(&mut self, next: Vec<usize>) {
        if next.iter().enumerate().all(|(position, index)| position == *index) && next.len() == self.column_count() {
            self.persisted_order.clear();
        } else {
            let current: Vec<String> = next.iter().filter_map(|index| self.keys.get(*index).cloned()).collect();
            self.persisted_order = merge_unavailable_keys(&current, &self.persisted_order);
        }
        self.order = ordered_indexes(&self.keys, &self.persisted_order);
        self.refresh_visible();
    }

    /// `resetColumnOrder`
    pub fn reset_order(&mut self) {
        self.persisted_order.clear();
        self.order = (0..self.column_count()).collect();
        self.refresh_visible();
    }

    /// A header drag from display index `from` to `to` (`stopColumnHeaderDrag`,
    /// `useDataGridColumnLayout.ts:737-744`).
    pub fn move_visible(&mut self, from: usize, to: usize) {
        if from == to {
            return;
        }
        let next = move_visible_index(&self.order, &self.hidden, from, to);
        self.set_order(next);
    }

    /// `persistColumnOrder(indexes)` for a full order, hidden columns included (the Columns
    /// popover's `moveDisplayableColumn`).
    pub fn set_displayable_order(&mut self, next: Vec<usize>) {
        if next.len() == self.column_count() {
            self.set_order(next);
        }
    }

    /// `freezeToColumn`: freezes display columns `0..=display_ix`.
    pub fn freeze_to(&mut self, display_ix: usize) {
        self.set_frozen(display_ix.saturating_add(1));
    }

    /// `unfreezeAllColumns` (`useDataGridColumnLayout.ts:282-300`): also restores the order
    /// "Freeze Selected Columns" replaced (kept for the session; Vue also stores it with the
    /// frozen count).
    pub fn unfreeze(&mut self) {
        self.set_frozen(0);
        if let Some(snapshot) = self.order_before_freeze.take() {
            if snapshot.is_empty() {
                self.reset_order();
            } else {
                self.persisted_order = snapshot;
                self.order = ordered_indexes(&self.keys, &self.persisted_order);
                self.refresh_visible();
            }
        }
    }

    /// `freezeSelectedColumns` (`useDataGridColumnLayout.ts:265-280`): the selected display
    /// columns move to the front, in display order, and are frozen.
    pub fn freeze_selected(&mut self, display: &[usize]) {
        let mut sorted = display.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        let selected: Vec<usize> = sorted.iter().filter_map(|ix| self.visible.get(*ix).copied()).collect();
        if selected.is_empty() {
            return;
        }
        if self.order_before_freeze.is_none() {
            self.order_before_freeze = Some(self.persisted_order.clone());
        }
        let rest = self.order.iter().copied().filter(|col| !selected.contains(col));
        let next: Vec<usize> = selected.iter().copied().chain(rest).collect();
        let count = selected.len();
        self.set_order(next);
        self.set_frozen(count);
    }

    /// `setFrozenColumnCount` / `loadFrozenColumnCount`: clamped to the visible count.
    pub fn set_frozen(&mut self, count: usize) {
        self.frozen = count.min(self.visible.len());
    }

    pub fn frozen(&self) -> usize {
        self.frozen
    }

    pub fn set_width(&mut self, col: usize, w: f32, user: bool) {
        if let Some(width) = self.widths.get_mut(col) {
            *width = w;
            if user {
                self.user_sized[col] = true;
            }
        }
    }

    pub fn width(&self, col: usize) -> f32 {
        self.widths.get(col).copied().unwrap_or(COL_MIN_WIDTH)
    }

    pub fn is_user_sized(&self, col: usize) -> bool {
        self.user_sized.get(col).copied().unwrap_or(false)
    }

    /// `initColumnWidths(true)`: every width back to what it needs, no column user-sized.
    /// `needed` is indexed by result column.
    pub fn reset_widths(&mut self, needed: &[f32]) {
        for col in 0..self.column_count() {
            self.widths[col] = needed.get(col).copied().unwrap_or(COL_MIN_WIDTH);
            self.user_sized[col] = false;
        }
    }

    /// `growColumnWidthsToFitSamples` (`UR:93-109`): visible columns that the user has not
    /// sized grow to what they need now (a late page with longer values); none shrink.
    /// Returns whether any width changed.
    pub fn grow_widths(&mut self, needed: &[f32]) -> bool {
        let mut grew = false;
        for &col in &self.visible {
            if self.user_sized[col] {
                continue;
            }
            let need = needed.get(col).copied().unwrap_or(COL_MIN_WIDTH);
            if need > self.widths[col] {
                self.widths[col] = need;
                grew = true;
            }
        }
        grew
    }

    /// `applyNullColumnVisibility` (`:346-353`): drops the previous auto-hidden set, then,
    /// when `hide`, hides every all-NULL column not already hidden, keeping one visible.
    pub fn apply_all_null(&mut self, all_null: &[bool], hide: bool) {
        self.all_null = (0..self.column_count()).map(|col| all_null.get(col).copied().unwrap_or(false)).collect();
        self.null_hidden = hide;
        self.reapply_null_visibility();
    }

    fn reapply_null_visibility(&mut self) {
        for col in std::mem::take(&mut self.auto_hidden) {
            self.hidden.remove(&col);
        }
        if self.null_hidden {
            // `hiddenColumnIndexesWithAllNullColumns`
            for col in 0..self.column_count() {
                if self.all_null[col] && self.hidden.insert(col) {
                    self.auto_hidden.insert(col);
                }
            }
            let count = self.column_count();
            if count > 0 && self.hidden.len() == count {
                let restored = (0..count).find(|col| self.auto_hidden.contains(col)).unwrap_or(0);
                self.hidden.remove(&restored);
                self.auto_hidden.remove(&restored);
            }
        }
        self.refresh_visible();
    }

    /// The layout to save for `keys`.
    pub fn layout(&self, keys: &[String]) -> StoredLayout {
        if keys == self.keys.as_slice() {
            return StoredLayout {
                order_keys: self.persisted_order.clone(),
                hidden_keys: self.persisted_hidden.clone(),
            };
        }
        // Keys never applied: describe the current state with them.
        let default_order = !self.has_custom_order();
        StoredLayout {
            order_keys: if default_order {
                Vec::new()
            } else {
                self.order.iter().filter_map(|index| keys.get(*index).cloned()).collect()
            },
            hidden_keys: (0..self.column_count())
                .filter(|index| self.hidden.contains(index) && !self.auto_hidden.contains(index))
                .filter_map(|index| keys.get(index).cloned())
                .collect(),
        }
    }

    /// `loadColumnLayout` + `resetColumnVisibility` (`:237-246, 374-378`) for a stored layout
    /// (`StoredLayout::default()` when there is none). `keys` are the result's
    /// [`column_order_keys`].
    pub fn apply_layout(&mut self, keys: &[String], l: &StoredLayout) {
        let count = self.column_count();
        self.keys = (0..count)
            .map(|index| keys.get(index).cloned().unwrap_or_else(|| format!("#{}\0{}", index + 1, 0)))
            .collect();
        self.persisted_order = l.order_keys.clone();
        self.persisted_hidden = l.hidden_keys.clone();
        self.order = ordered_indexes(&self.keys, &self.persisted_order);
        // `hiddenColumnIndexesForKeys`: one column always stays visible.
        let hidden_keys: HashSet<&str> = l.hidden_keys.iter().map(String::as_str).collect();
        self.hidden = (0..count).filter(|index| hidden_keys.contains(self.keys[*index].as_str())).collect();
        if count > 0 && self.hidden.len() == count {
            self.hidden.remove(&0);
        }
        self.auto_hidden.clear();
        self.reapply_null_visibility();
    }
}

#[cfg(test)]
mod tests {
    use dbx_core::db::QueryResult;
    use serde_json::{json, Value};

    use super::*;

    fn keys(list: &[&str]) -> Vec<String> {
        list.iter().map(|key| key.to_string()).collect()
    }

    fn result(columns: &[&str], rows: Value) -> CompactResult {
        let result: QueryResult = serde_json::from_value(
            json!({ "columns": columns, "rows": rows, "affected_rows": 0, "execution_time_ms": 0 }),
        )
        .expect("result");
        CompactResult::from(result)
    }

    #[test]
    fn order_keys_count_duplicates() {
        let columns = keys(&["id", "id", "", "name"]);
        let sources = keys(&["", "t.id", "", "id"]);
        assert_eq!(column_order_keys(&columns, &sources), keys(&["id\00", "t.id\00", "#3\00", "id\01"]));
    }

    #[test]
    fn move_with_hidden_columns_and_reset() {
        let k = keys(&["a\00", "b\00", "c\00", "d\00"]);
        let mut model = ColumnModel::new(4);
        model.apply_layout(&k, &StoredLayout::default());
        model.set_hidden(1, true);
        assert_eq!(model.visible(), [0, 2, 3]);
        model.move_visible(0, 2);
        assert_eq!(model.visible(), [2, 3, 0]);
        assert_eq!(model.order(), [1, 2, 3, 0]);
        assert_eq!(model.layout(&k).order_keys, keys(&["b\00", "c\00", "d\00", "a\00"]));
        assert_eq!(model.layout(&k).hidden_keys, keys(&["b\00"]));
        model.reset_order();
        assert_eq!(model.visible(), [0, 2, 3]);
        assert!(model.layout(&k).order_keys.is_empty());
    }

    #[test]
    fn unknown_keys_are_merged() {
        let k = keys(&["a\00", "b\00", "c\00"]);
        let mut model = ColumnModel::new(3);
        let stored =
            StoredLayout { order_keys: keys(&["gone\00", "c\00", "old\00", "a\00"]), hidden_keys: keys(&["x\00"]) };
        model.apply_layout(&k, &stored);
        assert_eq!(model.visible(), [2, 0, 1]);
        model.move_visible(2, 0);
        assert_eq!(model.layout(&k).order_keys, keys(&["gone\00", "b\00", "c\00", "old\00", "a\00"]));
        model.set_hidden(0, true);
        assert_eq!(model.layout(&k).hidden_keys, keys(&["x\00", "a\00"]));
    }

    #[test]
    fn last_column_stays_visible() {
        let mut model = ColumnModel::new(2);
        model.set_hidden(0, true);
        model.set_hidden(1, true);
        assert_eq!(model.visible(), [1]);
        model.invert_hidden();
        assert_eq!(model.visible(), [0]);
        model.show_all();
        assert_eq!(model.visible(), [0, 1]);
    }

    #[test]
    fn all_null_matches_vue() {
        let r = result(&["a", "b", "c"], json!([[1, null, null], [null, null, 2]]));
        assert_eq!(all_null_columns(&r), [false, true, false]);
        assert_eq!(all_null_columns(&result(&["a"], json!([]))), [false]);
        // A short row's missing cell is `undefined`, not `null`.
        assert_eq!(all_null_columns(&result(&["a", "b"], json!([[null], [null, null]]))), [true, false]);
        let mut model = ColumnModel::new(3);
        model.apply_all_null(&[true, true, true], true);
        // Every column is all-NULL: Vue restores the first auto-hidden one so a column stays visible.
        assert_eq!(model.visible(), [0]);
        assert!(model.is_auto_hidden(1) && !model.is_auto_hidden(0));
        model.apply_all_null(&[true, true, true], false);
        assert_eq!(model.visible(), [0, 1, 2]);
    }

    #[test]
    fn frozen_count_follows_visible_columns() {
        let mut model = ColumnModel::new(4);
        model.freeze_to(2);
        assert_eq!(model.frozen(), 3);
        model.set_hidden(0, true);
        model.set_hidden(1, true);
        assert_eq!(model.frozen(), 2);
        model.unfreeze();
        assert_eq!(model.frozen(), 0);
        model.set_frozen(9);
        assert_eq!(model.frozen(), 2);
    }

    #[test]
    fn grow_only_unless_user_sized() {
        let mut model = ColumnModel::new(3);
        model.reset_widths(&[100., 100., 100.]);
        model.set_width(1, 80., true);
        model.set_hidden(2, true);
        assert!(model.grow_widths(&[150., 150., 150.]));
        assert_eq!([model.width(0), model.width(1), model.width(2)], [150., 80., 100.]);
        assert!(!model.grow_widths(&[120., 200., 90.]));
        assert_eq!(model.width(0), 150.);
        model.reset_widths(&[70., 70., 70.]);
        assert!(!model.is_user_sized(1));
        assert_eq!(model.width(1), 70.);
    }
}
