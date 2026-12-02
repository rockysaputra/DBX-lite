//! The pure rules of the grid toolbar, ported from `lib/dataGrid/dataGridToolbar.ts`,
//! `lib/dataGrid/dataGridColumnLookup.ts`, `lib/sql/identifierSearch.ts` and
//! `components/grid/dataGridColumnLayoutPopover.ts`.
//!
//! `tests/grid_parity.rs` replays the Vue outputs recorded by `scripts/gpui/grid-parity.mjs`
//! (`toolbarCompact`, `collapseCount`, `intervalOptions`, `columnFilter`).

/// `DATA_GRID_COMPACT_TOPBAR_MIN_WIDTH`.
pub const COMPACT_MIN_WIDTH: f32 = 900.;
/// `DATA_GRID_COMPACT_TOPBAR_MAX_WIDTH`, which is also `DATA_GRID_CONDITION_TOOLBAR_MIN_WIDTH`:
/// `DataGrid.vue:747-748` passes it as the minimum, so the grid's breakpoint is always 1050.
pub const COMPACT_MAX_WIDTH: f32 = 1050.;
const COMPACT_VIEWPORT_RATIO: f32 = 0.75;
const COLLAPSE_STEP: f32 = 40.;

/// `AUTO_REFRESH_INTERVAL_OPTIONS` (`DataGrid.vue:569`).
pub const AUTO_REFRESH_INTERVALS: [u32; 5] = [5, 10, 30, 60, 300];
/// `useDataGridAutoRefresh` default `initialIntervalSeconds`.
pub const AUTO_REFRESH_DEFAULT_SECONDS: u32 = 10;

/// The toolbar actions in `DATA_GRID_TOOLBAR_ACTION_COLLAPSE_ORDER` (`dataGridToolbar.ts:8`).
/// A read-only result grid shows `Refresh`, `AutoRefresh` and `Navigation` (Go to column).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolbarAction {
    Refresh,
    AutoRefresh,
    Navigation,
    CopyData,
    AddRow,
    DeleteRow,
    ExportData,
    Transpose,
    TableInfo,
    LayerPreview,
    Preview,
    Save,
    Rollback,
}

/// `DATA_GRID_TOOLBAR_ACTION_COLLAPSE_ORDER`.
pub const COLLAPSE_ORDER: [ToolbarAction; 13] = [
    ToolbarAction::Refresh,
    ToolbarAction::AutoRefresh,
    ToolbarAction::Navigation,
    ToolbarAction::CopyData,
    ToolbarAction::AddRow,
    ToolbarAction::DeleteRow,
    ToolbarAction::ExportData,
    ToolbarAction::Transpose,
    ToolbarAction::TableInfo,
    ToolbarAction::LayerPreview,
    ToolbarAction::Preview,
    ToolbarAction::Save,
    ToolbarAction::Rollback,
];

/// `dataGridToolbarCompactBreakpoint(viewportWidth, minimumWidth)`.
pub fn compact_breakpoint(viewport_w: f32, minimum: f32) -> f32 {
    let viewport = if viewport_w.is_finite() { viewport_w.max(0.) } else { COMPACT_MAX_WIDTH };
    let minimum = minimum.clamp(COMPACT_MIN_WIDTH, COMPACT_MAX_WIDTH);
    (viewport * COMPACT_VIEWPORT_RATIO).max(minimum).min(COMPACT_MAX_WIDTH)
}

/// `isDataGridToolbarCompact(toolbarWidth, viewportWidth, minimumWidth)`.
pub fn toolbar_compact_with(toolbar_w: f32, viewport_w: f32, minimum: f32) -> bool {
    toolbar_w > 0. && toolbar_w < compact_breakpoint(viewport_w, minimum)
}

/// `isDataGridToolbarCompact(toolbarWidth, viewportWidth)` with the default minimum.
pub fn toolbar_compact(toolbar_w: f32, viewport_w: f32) -> bool {
    toolbar_compact_with(toolbar_w, viewport_w, COMPACT_MIN_WIDTH)
}

/// `dataGridToolbarActionCollapseCount(toolbarWidth, viewportWidth, minimumWidth)`.
pub fn collapse_count_with(toolbar_w: f32, viewport_w: f32, minimum: f32) -> usize {
    if !toolbar_w.is_finite() || toolbar_w <= 0. {
        return 0;
    }
    let deficit = compact_breakpoint(viewport_w, minimum) - toolbar_w;
    if deficit <= 0. {
        return 0;
    }
    ((deficit / COLLAPSE_STEP).ceil() as usize).min(COLLAPSE_ORDER.len())
}

/// `dataGridToolbarActionCollapseCount(toolbarWidth, viewportWidth)` with the default minimum.
pub fn collapse_count(toolbar_w: f32, viewport_w: f32) -> usize {
    collapse_count_with(toolbar_w, viewport_w, COMPACT_MIN_WIDTH)
}

/// `isDataGridToolbarActionCompact(action, visibleActions, compactActionCount, forceCompact)`.
pub fn action_compact(action: ToolbarAction, visible: &[ToolbarAction], count: usize, force: bool) -> bool {
    if force {
        return true;
    }
    visible.iter().position(|candidate| *candidate == action).is_some_and(|index| index < count)
}

/// `dataGridToolbarIntervalOptions`: the presets plus the current interval, positive, unique
/// and ascending.
pub fn interval_options(options: &[u32], current: u32) -> Vec<u32> {
    let mut all: Vec<u32> = options.iter().copied().chain([current]).filter(|seconds| *seconds > 0).collect();
    all.sort_unstable();
    all.dedup();
    all
}

// ---- column lookup ----

/// `DataGridColumnLookupItem` (+ the `visible` and `displayPosition` of a layout option).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnLookupItem {
    /// Result column index.
    pub index: usize,
    pub name: String,
    pub source_name: Option<String>,
    pub comment: Option<String>,
    pub visible: bool,
    /// Position in `orderedDisplayableColumnIndexes`.
    pub display_position: usize,
}

/// `identifierMatchScore` (`lib/sql/identifierSearch.ts`) with its Han / pinyin-initials branch;
/// the one port lives in the completion ranking.
pub fn identifier_match_score(candidate: &str, query: &str) -> f64 {
    crate::sql::completion::ranking::identifier_match_score(candidate, query)
}

/// `matchesIdentifierSearch`.
pub fn matches_identifier_search(candidate: &str, query: &str) -> bool {
    identifier_match_score(candidate, query.trim()) >= 0.
}

/// `filterDataGridColumnLookupItems`: a blank query keeps everything; else the name, source
/// name or comment must match.
pub fn filter_column_lookup(items: &[ColumnLookupItem], query: &str) -> Vec<ColumnLookupItem> {
    let query = query.trim();
    if query.is_empty() {
        return items.to_vec();
    }
    items
        .iter()
        .filter(|item| {
            [Some(item.name.as_str()), item.source_name.as_deref(), item.comment.as_deref()]
                .into_iter()
                .flatten()
                .any(|value| matches_identifier_search(value, query))
        })
        .cloned()
        .collect()
}

// ---- column layout popover ----

/// `DATA_GRID_COLUMN_LAYOUT_ROW_HEIGHT`.
pub const LAYOUT_ROW_HEIGHT: f32 = 28.;
/// `DATA_GRID_COLUMN_LAYOUT_VIEWPORT_HEIGHT`.
pub const LAYOUT_VIEWPORT_HEIGHT: f32 = 288.;
/// `DATA_GRID_COLUMN_LAYOUT_DRAG_THRESHOLD`.
pub const LAYOUT_DRAG_THRESHOLD: f32 = 5.;

/// `dataGridColumnLayoutDropTarget`: `(insertion_index, to_display_position)`.
pub fn layout_drop_target(
    client_y: f32,
    list_top: f32,
    scroll_top: f32,
    item_count: usize,
    from: usize,
) -> (usize, usize) {
    let total = item_count as f32 * LAYOUT_ROW_HEIGHT;
    let relative = (client_y - list_top + scroll_top).clamp(0., total);
    let row = ((relative / LAYOUT_ROW_HEIGHT).floor() as usize).min(item_count.saturating_sub(1));
    let in_row = relative - row as f32 * LAYOUT_ROW_HEIGHT;
    let insertion = if relative >= total || in_row >= LAYOUT_ROW_HEIGHT / 2. { (row + 1).min(item_count) } else { row };
    let before_removal = if insertion > from { insertion - 1 } else { insertion };
    (insertion, before_removal.min(item_count.saturating_sub(1)))
}

/// `moveDisplayableColumnIndex`: moves the entry at `from` to `to` (both clamped).
pub fn move_displayable(order: &[usize], from: usize, to: usize) -> Vec<usize> {
    let mut next = order.to_vec();
    if next.is_empty() {
        return next;
    }
    let last = next.len() - 1;
    let moved = next.remove(from.min(last));
    next.insert(to.min(last), moved);
    next
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapse_order_is_refresh_auto_navigation() {
        let visible = [ToolbarAction::Refresh, ToolbarAction::AutoRefresh, ToolbarAction::Navigation];
        let flags = |count| visible.map(|a| action_compact(a, &visible, count, false));
        assert_eq!(flags(0), [false, false, false]);
        assert_eq!(flags(1), [true, false, false]);
        assert_eq!(flags(2), [true, true, false]);
        assert_eq!(flags(3), [true, true, true]);
        assert!(action_compact(ToolbarAction::Save, &visible, 0, true));
        assert!(!action_compact(ToolbarAction::Save, &visible, 5, false));
    }

    #[test]
    fn drop_target_and_move_match_vue() {
        // Third row's lower half: insert after it.
        assert_eq!(layout_drop_target(2. * 28. + 20., 0., 0., 5, 0), (3, 2));
        assert_eq!(layout_drop_target(2. * 28. + 20., 0., 0., 5, 4), (3, 3));
        assert_eq!(layout_drop_target(1000., 0., 0., 5, 1), (5, 4));
        assert_eq!(layout_drop_target(-50., 0., 0., 5, 3), (0, 0));
        assert_eq!(move_displayable(&[0, 1, 2, 3], 0, 2), vec![1, 2, 0, 3]);
        assert_eq!(move_displayable(&[0, 1, 2, 3], 3, 0), vec![3, 0, 1, 2]);
        assert_eq!(move_displayable(&[], 1, 0), Vec::<usize>::new());
    }

    #[test]
    fn identifier_search_basics() {
        assert!(matches_identifier_search("userProfile", "up"));
        assert!(matches_identifier_search("order_id", "id"));
        assert!(!matches_identifier_search("order_id", "zz"));
        assert!(matches_identifier_search("anything", "  "));
    }
}
