//! The rows the grid shows, as the copy, the search and the selection summary read them: the
//! loaded result seen through the sort / filter permutation, the pending new rows and the pending
//! cell edits (`displayItems`, whose `data` is `rowDataWithChanges`, `DG:4336-4430`).
//!
//! Nothing here copies rows. The permutation and the display map are shared slices; the overlay is
//! a [`PendingChanges`] without its undo history, which holds only the cells the user changed.

use std::sync::Arc;

use serde_json::Value;

use super::edit::pending::{PendingChanges, RowRef};

/// A display row → loaded row / pending row mapping plus the pending values.
#[derive(Clone, Default)]
pub struct RowView {
    /// The local-sort / filter permutation (display → result row).
    pub order: Option<Arc<[u32]>>,
    /// `displayRowRefs` while there are pending new rows or a status filter.
    pub map: Option<Arc<[RowRef]>>,
    /// The pending overlay (changed cells and new rows only).
    pub pending: Option<Arc<PendingChanges>>,
}

impl RowView {
    /// The view of a permutation alone (no pending rows or edits).
    pub fn plain(order: Option<&[u32]>) -> Self {
        Self { order: order.map(Arc::from), map: None, pending: None }
    }

    /// The rows shown, `total` being the result's row count.
    pub fn len(&self, total: usize) -> usize {
        if let Some(map) = &self.map {
            return map.len();
        }
        self.order.as_ref().map_or(total, |order| order.len())
    }

    /// The row shown at `display`, if there is one.
    pub fn row_ref(&self, display: usize, total: usize) -> Option<RowRef> {
        if let Some(map) = &self.map {
            return map.get(display).copied();
        }
        let row = match &self.order {
            Some(order) => *order.get(display)? as usize,
            None => (display < total).then_some(display)?,
        };
        Some(RowRef::Source(u32::try_from(row).ok()?))
    }

    /// The pending value of `row`'s column `col`: an edited cell of a loaded row, any cell of a
    /// pending new row. `None` reads the loaded cell.
    pub fn pending_value(&self, row: RowRef, col: usize) -> Option<&Value> {
        self.pending.as_ref()?.value(row, col)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn plain_view_follows_the_permutation() {
        let view = RowView::plain(Some(&[2, 0, 1]));
        assert_eq!(view.len(3), 3);
        assert_eq!(view.row_ref(0, 3), Some(RowRef::Source(2)));
        assert_eq!(view.row_ref(3, 3), None);
        let identity = RowView::default();
        assert_eq!(identity.row_ref(1, 3), Some(RowRef::Source(1)));
        assert_eq!(identity.row_ref(3, 3), None);
    }

    #[test]
    fn pending_values_come_from_the_overlay() {
        let mut pending = PendingChanges::new();
        pending.set_cell(RowRef::Source(1), 0, json!("edited"), &json!("old"));
        let new_row = pending.add_rows(1, None, 2).expect("a new row");
        pending.set_cell(new_row, 1, json!(7), &json!(null));
        let view = RowView { pending: Some(Arc::new(pending.overlay_copy())), ..RowView::default() };
        assert_eq!(view.pending_value(RowRef::Source(1), 0), Some(&json!("edited")));
        assert_eq!(view.pending_value(RowRef::Source(0), 0), None);
        assert_eq!(view.pending_value(new_row, 1), Some(&json!(7)));
    }
}
