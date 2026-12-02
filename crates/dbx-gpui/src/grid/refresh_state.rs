//! In-place refresh of a grid (`DataGrid.vue` "DG"): `prepareFullReload` (`DG:4085-4100`) captures
//! the selection, the detail panel and the viewport anchor before the Refresh is emitted; the
//! `props.result` watcher (`DG:9655-9717`) restores them over the new rows
//! (`restoreSelectionAfterRefresh`, `restoreDetailsAfterRefresh`,
//! `restoreViewportAnchorAfterRefresh`) instead of scrolling to the top.
//!
//! Rows are identified by their content (`lib/dataGrid/dataGridSelectionPersistence.ts`: a query
//! result has no primary keys, so the identity is the whole row plus its occurrence among equal
//! rows). Only the rows the snapshot names are hashed and remembered; nothing is kept per row of
//! the result.

use std::collections::{BTreeSet, HashMap, HashSet};

use gpui_kit::Context;

use super::compact::CompactRows;
use super::data_grid::DataGrid;
use super::delegate::GRID_ROW_HEIGHT;
use super::selection::{row_scroll_top, CellPos, RestoredSelection, ScrollAlign};

/// `RowIdentityToken`: the row's content hash and how many equal rows come before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct RowId {
    hash: u64,
    occurrence: u32,
}

/// `PersistedDataGridSelectionState` with result rows as [`RowId`] and result columns as indexes.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SelectionSnap {
    Rows { rows: Vec<RowId>, anchor: Option<RowId> },
    Columns(Vec<usize>),
    Range { anchor: (RowId, usize), focus: (RowId, usize), selecting_all: bool },
    Cells(Vec<(RowId, usize)>),
}

/// `captureViewportAnchorForRefresh` (`DG:4861-4878`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ViewportAnchor {
    row: Option<RowId>,
    fallback: usize,
    offset: f32,
}

/// What `prepareFullReload` keeps for the next result.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RefreshSnapshot {
    /// The result columns (`columnSignature`): rows are only matched over the same columns.
    columns: Vec<String>,
    selection: Option<SelectionSnap>,
    /// `captureDetailsForRefresh` (`DG:4928-4941`): the side panel's cell.
    detail: Option<(RowId, usize)>,
    viewport: Option<ViewportAnchor>,
}

/// The grid's refresh markers (`preservedSelectionOnNextResult` and friends).
#[derive(Default)]
pub(crate) struct RefreshRestore {
    /// Armed by `refresh()` for the grid revision it was taken on.
    armed: Option<(u64, RefreshSnapshot)>,
    /// The new rows landed while the search was still filtering them: restored when it ends.
    pub(super) after_search: Option<RefreshSnapshot>,
}

impl RefreshRestore {
    pub(crate) fn arm(&mut self, revision: u64, snapshot: RefreshSnapshot) {
        self.armed = Some((revision, snapshot));
        self.after_search = None;
    }

    /// The markers are consumed by the next result (`DG:9660-9668`). They apply only when it is
    /// the same grid generation: a new run re-keys the grid in Vue (`QS:4711`), so its result is
    /// a new dataset, never an in-place refresh.
    pub(crate) fn take_armed(&mut self, revision: u64) -> Option<RefreshSnapshot> {
        self.after_search = None;
        let (armed, snapshot) = self.armed.take()?;
        (armed == revision).then_some(snapshot)
    }

    #[cfg(test)]
    pub(crate) fn is_armed(&self) -> bool {
        self.armed.is_some()
    }
}

/// The [`RowId`] of each row in `wanted`.
pub(crate) fn row_ids(rows: &CompactRows, wanted: &BTreeSet<usize>) -> HashMap<usize, RowId> {
    let Some(last) = wanted.iter().copied().filter(|row| *row < rows.len()).max() else { return HashMap::new() };
    let hashes: HashSet<u64> = wanted.iter().filter(|row| **row < rows.len()).map(|row| rows.row_hash(*row)).collect();
    let mut seen: HashMap<u64, u32> = HashMap::new();
    let mut out = HashMap::new();
    for row in 0..=last {
        let hash = rows.row_hash(row);
        if !hashes.contains(&hash) {
            continue;
        }
        let count = seen.entry(hash).or_default();
        if wanted.contains(&row) {
            out.insert(row, RowId { hash, occurrence: *count });
        }
        *count += 1;
    }
    out
}

/// The result row of each id found in `rows` (`buildRowTokens` over the new rows).
pub(crate) fn locate(rows: &CompactRows, ids: &HashSet<RowId>) -> HashMap<RowId, usize> {
    let hashes: HashSet<u64> = ids.iter().map(|id| id.hash).collect();
    let mut seen: HashMap<u64, u32> = HashMap::new();
    let mut out = HashMap::new();
    for row in 0..rows.len() {
        if out.len() == ids.len() {
            break;
        }
        let hash = rows.row_hash(row);
        if !hashes.contains(&hash) {
            continue;
        }
        let count = seen.entry(hash).or_default();
        let id = RowId { hash, occurrence: *count };
        *count += 1;
        if ids.contains(&id) {
            out.insert(id, row);
        }
    }
    out
}

fn normalize(name: &str) -> String {
    name.trim().to_lowercase()
}

/// `ColumnIdentityToken` of result column `col`: its normalised name and occurrence.
fn column_token(columns: &[String], col: usize) -> Option<(String, usize)> {
    let name = normalize(columns.get(col)?);
    let occurrence = columns[..col].iter().filter(|other| normalize(other) == name).count();
    Some((name, occurrence))
}

fn find_column(columns: &[String], token: &(String, usize)) -> Option<usize> {
    columns.iter().enumerate().filter(|(_, name)| normalize(name) == token.0).nth(token.1).map(|(index, _)| index)
}

/// Maps the snapshot onto the new rows. `display_of` gives the display row of a result row
/// (`None` when it is filtered out), `visible` the display columns as result columns.
pub(crate) struct Restored {
    pub selection: Option<RestoredSelection>,
    /// `scrollRowIndex` and the column to scroll to for a range (display coordinates).
    pub scroll: Option<(usize, Option<usize>)>,
    /// The detail panel's (display row, result column).
    pub detail: Option<(usize, usize)>,
    /// The scroll top the viewport anchor asks for (`DG:4880-4904`).
    pub scroll_top: Option<f32>,
}

pub(crate) fn restore(
    snapshot: &RefreshSnapshot,
    columns: &[String],
    rows: &CompactRows,
    display_rows: usize,
    visible: &[usize],
    display_of: &dyn Fn(usize) -> Option<usize>,
) -> Restored {
    let same_columns = snapshot.columns.len() == columns.len()
        && snapshot.columns.iter().zip(columns).all(|(a, b)| normalize(a) == normalize(b));
    let display_col = |actual: usize| visible.iter().position(|col| *col == actual);

    let mut ids: HashSet<RowId> = HashSet::new();
    if same_columns {
        match &snapshot.selection {
            Some(SelectionSnap::Rows { rows, anchor }) => ids.extend(rows.iter().chain(anchor.iter())),
            Some(SelectionSnap::Range { anchor, focus, .. }) => ids.extend([anchor.0, focus.0]),
            Some(SelectionSnap::Cells(cells)) => ids.extend(cells.iter().map(|(row, _)| *row)),
            _ => {}
        }
        ids.extend(snapshot.detail.iter().map(|(row, _)| *row));
        ids.extend(snapshot.viewport.iter().filter_map(|anchor| anchor.row));
    }
    let found = if ids.is_empty() { HashMap::new() } else { locate(rows, &ids) };
    let display = |id: &RowId| found.get(id).copied().and_then(display_of);

    let mut scroll = None;
    let selection = match &snapshot.selection {
        // Columns are matched by name even when other columns changed (`DG:211-214` of the
        // persistence module).
        Some(SelectionSnap::Columns(cols)) => {
            let restored: Vec<usize> = cols
                .iter()
                .filter_map(|col| column_token(&snapshot.columns, *col))
                .filter_map(|token| find_column(columns, &token))
                .filter_map(display_col)
                .collect();
            (!restored.is_empty()).then_some(RestoredSelection::Columns(restored))
        }
        _ if !same_columns => None,
        Some(SelectionSnap::Rows { rows: wanted, anchor }) => {
            let restored: Vec<usize> = wanted.iter().filter_map(display).collect();
            restored.first().copied().map(|first| {
                scroll = Some((first, None));
                let anchor = anchor.as_ref().and_then(display).unwrap_or(first);
                RestoredSelection::Rows { rows: restored, anchor }
            })
        }
        Some(SelectionSnap::Range { selecting_all: true, .. }) if display_rows > 0 && !visible.is_empty() => {
            scroll = Some((0, None));
            Some(RestoredSelection::Range {
                anchor: CellPos::new(0, 0),
                focus: CellPos::new(display_rows - 1, visible.len() - 1),
                selecting_all: true,
            })
        }
        Some(SelectionSnap::Range { anchor, focus, selecting_all }) => {
            let cell = |(row, col): &(RowId, usize)| Some(CellPos::new(display(row)?, display_col(*col)?));
            match (cell(anchor), cell(focus)) {
                (Some(anchor), Some(focus)) => {
                    scroll = Some((focus.row, Some(focus.col)));
                    Some(RestoredSelection::Range { anchor, focus, selecting_all: *selecting_all })
                }
                _ => None,
            }
        }
        Some(SelectionSnap::Cells(cells)) => {
            let mut restored = BTreeSet::new();
            for (row, col) in cells {
                if let (Some(row), Some(col)) = (display(row), display_col(*col)) {
                    restored.insert(CellPos::new(row, col));
                    scroll = Some((row, None));
                }
            }
            (!restored.is_empty()).then_some(RestoredSelection::Cells(restored))
        }
        None => None,
    };

    let detail = snapshot
        .detail
        .as_ref()
        .filter(|_| same_columns)
        .and_then(|(row, col)| Some((display(row)?, *col)).filter(|(_, col)| display_col(*col).is_some()));

    let scroll_top = snapshot.viewport.as_ref().filter(|_| display_rows > 0).map(|anchor| {
        let row = anchor.row.as_ref().and_then(display).unwrap_or(anchor.fallback).min(display_rows - 1);
        row as f32 * GRID_ROW_HEIGHT + anchor.offset
    });

    Restored { selection, scroll, detail, scroll_top }
}

impl DataGrid {
    /// `prepareFullReload`'s captures (`DG:4085-4100`): `captureCurrentSelectionForRefresh`,
    /// `captureDetailsForRefresh` and `captureViewportAnchorForRefresh`.
    pub(super) fn capture_for_refresh(&self, cx: &gpui_kit::App) -> RefreshSnapshot {
        let data = &self.data;
        let visible = data.columns.visible();
        let display_rows = data.display_rows();
        let sel = self.selection.borrow();

        // Every display row the snapshot names, as result rows.
        let mut wanted = BTreeSet::new();
        let to_row = |display: usize| (display < display_rows).then(|| data.data_row(display));
        let selection_rows: Vec<usize> = if !sel.selected_columns().is_empty() {
            Vec::new()
        } else if !sel.selected_rows().is_empty() {
            sel.selected_rows().iter().copied().chain(sel.last_clicked_row()).collect()
        } else if !sel.discrete_cells().is_empty() {
            sel.discrete_cells().iter().map(|cell| cell.row).collect()
        } else {
            sel.anchor().into_iter().chain(sel.focus()).map(|cell| cell.row).collect()
        };
        wanted.extend(selection_rows.iter().filter_map(|row| to_row(*row)));
        let detail = self.detail_target().filter(|(_, col)| visible.contains(col));
        wanted.extend(detail.and_then(|(row, _)| to_row(row)));
        let viewport =
            self.body_viewport(cx).map(|(_, top, _)| top).filter(|top| *top > 0. && display_rows > 0).map(|top| {
                let fallback = ((top / GRID_ROW_HEIGHT).floor() as usize).min(display_rows - 1);
                (fallback, (top - fallback as f32 * GRID_ROW_HEIGHT).max(0.))
            });
        wanted.extend(viewport.and_then(|(fallback, _)| to_row(fallback)));

        let ids = row_ids(&data.result.rows, &wanted);
        let id_of = |display: usize| to_row(display).and_then(|row| ids.get(&row).copied());
        let actual = |display_col: usize| visible.get(display_col).copied();
        let cell = |p: CellPos| Some((id_of(p.row)?, actual(p.col)?));

        let selection = if !sel.selected_columns().is_empty() {
            let cols: Vec<usize> = sel.selected_columns().iter().filter_map(|col| actual(*col)).collect();
            (!cols.is_empty()).then_some(SelectionSnap::Columns(cols))
        } else if !sel.selected_rows().is_empty() {
            // `displayItems` order (`captureDataGridSelection`, persistence `:161-168`).
            let rows: Vec<RowId> = sel.selected_rows().iter().filter_map(|row| id_of(*row)).collect();
            let anchor = sel.last_clicked_row().and_then(id_of);
            (!rows.is_empty()).then_some(SelectionSnap::Rows { rows, anchor })
        } else if !sel.discrete_cells().is_empty() {
            let cells: Vec<(RowId, usize)> = sel.discrete_cells().iter().filter_map(|p| cell(*p)).collect();
            (!cells.is_empty()).then_some(SelectionSnap::Cells(cells))
        } else {
            match (sel.anchor(), sel.focus()) {
                (Some(anchor), Some(focus)) => match (cell(anchor), cell(focus)) {
                    (Some(anchor), Some(focus)) => {
                        Some(SelectionSnap::Range { anchor, focus, selecting_all: sel.is_selecting_all() })
                    }
                    _ => None,
                },
                _ => None,
            }
        };

        RefreshSnapshot {
            columns: data.result.columns.clone(),
            selection,
            detail: detail.and_then(|(row, col)| Some((id_of(row)?, col))),
            viewport: viewport.map(|(fallback, offset)| ViewportAnchor { row: id_of(fallback), fallback, offset }),
        }
    }

    /// After `set_source` took the new rows of an in-place refresh. While the search still filters
    /// the new rows on the background executor, the restore waits for it (Vue's filter is
    /// synchronous, so its restore runs over the filtered rows).
    pub(super) fn restore_after_refresh(&mut self, snapshot: RefreshSnapshot, cx: &mut Context<Self>) {
        if self.search.job.is_some() {
            self.refresh_restore.after_search = Some(snapshot);
        } else {
            self.apply_refresh_snapshot(snapshot, cx);
        }
    }

    /// The tail of the `props.result` watcher (`DG:9715-9717`).
    pub(super) fn apply_refresh_snapshot(&mut self, snapshot: RefreshSnapshot, cx: &mut Context<Self>) {
        let restored = {
            let data = &self.data;
            let inverse: Option<HashMap<usize, usize>> = data
                .row_order
                .as_ref()
                .map(|order| order.iter().enumerate().map(|(display, row)| (*row as usize, display)).collect());
            let rows = data.result.rows.len();
            let display_of = |row: usize| match &inverse {
                Some(inverse) => inverse.get(&row).copied(),
                None => (row < rows).then_some(row),
            };
            restore(
                &snapshot,
                &data.result.columns,
                &data.result.rows,
                data.display_rows(),
                data.columns.visible(),
                &display_of,
            )
        };
        if let Some(selection) = restored.selection {
            self.update_selection(cx, |sel| sel.restore(selection));
            // `scrollCellIntoView` / `scrollGridRowIntoView` (`DG:5019-5023`, `:8500-8506`).
            match restored.scroll {
                Some((row, Some(col))) => {
                    self.scroll_cell_into_view(CellPos::new(row, col), ScrollAlign::Nearest, None, cx)
                }
                Some((row, None)) => {
                    if let Some((rect, top, _)) = self.body_viewport(cx) {
                        let next =
                            row_scroll_top(row, GRID_ROW_HEIGHT, f32::from(rect.size.height), top, ScrollAlign::Start);
                        self.set_scroll(Some(next), None, cx);
                    }
                }
                None => {}
            }
        }
        if let Some(target) = restored.detail {
            self.detail.target = Some(target);
            self.sync_detail_marks(cx);
        }
        // `restoreViewportAnchorAfterRefresh` runs last (`nextTick` + `requestAnimationFrame`).
        if let Some(top) = restored.scroll_top {
            self.set_scroll(Some(top), None, cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;

    fn rows(values: &[i64]) -> CompactRows {
        CompactRows::from_values(values.iter().map(|value| vec![json!(*value), Value::from("x")]).collect())
    }

    fn snapshot(
        rows: &CompactRows,
        selection: impl FnOnce(&HashMap<usize, RowId>) -> SelectionSnap,
    ) -> RefreshSnapshot {
        let ids = row_ids(rows, &(0..rows.len()).collect());
        RefreshSnapshot {
            columns: vec!["id".into(), "name".into()],
            selection: Some(selection(&ids)),
            detail: Some((ids[&2], 1)),
            viewport: Some(ViewportAnchor { row: Some(ids[&3]), fallback: 3, offset: 4. }),
        }
    }

    /// `restoreDataGridSelection` matches rows by content and occurrence, wherever they moved
    /// (`dataGridSelectionPersistence.ts:200-283`).
    #[test]
    fn refresh_restores_rows_by_content() {
        let before = rows(&[10, 20, 30, 40, 20]);
        let snap = snapshot(&before, |ids| SelectionSnap::Rows { rows: vec![ids[&1], ids[&4]], anchor: Some(ids[&4]) });
        // A row was inserted at the top: every row moved down by one.
        let after = rows(&[5, 10, 20, 30, 40, 20]);
        let columns = ["id".to_string(), "name".to_string()];
        let restored = restore(&snap, &columns, &after, after.len(), &[0, 1], &|row| Some(row));
        assert_eq!(restored.selection, Some(RestoredSelection::Rows { rows: vec![2, 5], anchor: 5 }));
        assert_eq!(restored.detail, Some((3, 1)), "the detail cell follows its row");
        assert_eq!(restored.scroll_top, Some(4. * GRID_ROW_HEIGHT + 4.), "the viewport anchor follows its row");
    }

    /// Gone rows are dropped; a range whose ends are gone is not restored; select-all stays
    /// select-all over the new rows (`:249-271`).
    #[test]
    fn refresh_restore_drops_missing_rows() {
        let before = rows(&[1, 2, 3, 4]);
        let columns = ["id".to_string(), "name".to_string()];
        let range = snapshot(&before, |ids| SelectionSnap::Range {
            anchor: (ids[&0], 0),
            focus: (ids[&1], 1),
            selecting_all: false,
        });
        let after = rows(&[2, 3, 4]);
        let restored = restore(&range, &columns, &after, after.len(), &[0, 1], &|row| Some(row));
        assert_eq!(restored.selection, None);
        assert_eq!(restored.scroll_top, Some(2. * GRID_ROW_HEIGHT + 4.));

        let all = snapshot(&before, |ids| SelectionSnap::Range {
            anchor: (ids[&0], 0),
            focus: (ids[&3], 1),
            selecting_all: true,
        });
        let restored = restore(&all, &columns, &after, after.len(), &[0, 1], &|row| Some(row));
        assert_eq!(
            restored.selection,
            Some(RestoredSelection::Range {
                anchor: CellPos::new(0, 0),
                focus: CellPos::new(2, 1),
                selecting_all: true
            })
        );
    }

    /// Other columns: rows are not matched (`columnSignature`), but a column selection is matched
    /// by name.
    #[test]
    fn refresh_restore_needs_same_columns_for_rows() {
        // `snapshot` remembers rows 2 and 3 for the detail cell and the viewport.
        let before = rows(&[1, 2, 3, 4]);
        let snap = snapshot(&before, |ids| SelectionSnap::Rows { rows: vec![ids[&0]], anchor: None });
        let other = ["id".to_string(), "label".to_string()];
        let restored = restore(&snap, &other, &before, before.len(), &[0, 1], &|row| Some(row));
        assert_eq!(restored.selection, None);
        assert_eq!(restored.detail, None);

        let cols = RefreshSnapshot { selection: Some(SelectionSnap::Columns(vec![0])), ..snap };
        let moved = ["label".to_string(), "ID".to_string()];
        let restored = restore(&cols, &moved, &before, before.len(), &[0, 1], &|row| Some(row));
        assert_eq!(restored.selection, Some(RestoredSelection::Columns(vec![1])));
    }

    /// Only the named rows are remembered (no per-row state for the whole result).
    #[test]
    fn row_ids_cover_only_wanted_rows() {
        let many = rows(&(0..1000).collect::<Vec<_>>());
        let ids = row_ids(&many, &[3, 700].into_iter().collect());
        assert_eq!(ids.len(), 2);
        assert_eq!(locate(&many, &ids.values().copied().collect()).len(), 2);
    }
}
