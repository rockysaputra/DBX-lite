//! Grid paste: clipboard text to a logical matrix, and the cells a matrix lands on.
//!
//! - `parse_clipboard`: `lib/dataGrid/dataGridClipboard.ts:55` `parseDataGridClipboard` over
//!   `gridSelection.ts:33` `parseClipboardTable`. The grid's own copy is remembered as a logical
//!   matrix, because plain TSV cannot escape embedded tabs or newlines.
//! - `plan_paste_cells`: `planDataGridPaste` (`:63`). `plan_paste` adds the anchor, the clip to the
//!   grid and the editable filter of `DataGrid.vue:7939-7958` `pasteRowsIntoSelection`.
//!
//! A single value filling a selection (`DataGrid.vue:7942`) and the batch append into blank new
//! rows belong to the grid (Task 5); they use [`parse_clipboard`] and [`plan_paste_cells`].

use serde_json::Value;

use crate::grid::CellPos;

/// The matrix the grid's own copy put on the clipboard (`rememberDataGridClipboardCopy`).
///
/// Vue also checks a clipboard write revision, so any later write by another source invalidates
/// the memory. The owner of this value drops it (sets the `Option` to `None`) on every other
/// clipboard write; a copy made by the grid replaces it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InternalClipboard {
    pub text: String,
    pub rows: Vec<Vec<Option<String>>>,
}

impl InternalClipboard {
    /// `rememberDataGridClipboardCopy(text, rows, header)`: the header cells print through
    /// `displayCellValue` (so a NULL header prints `NULL`), data NULLs stay `None`.
    pub fn new(text: impl Into<String>, rows: &[Vec<Value>], header: Option<&[Value]>) -> Self {
        let mut matrix = Vec::with_capacity(rows.len() + usize::from(header.is_some()));
        if let Some(header) = header {
            matrix.push(header.iter().map(|value| Some(display_cell_value(value))).collect());
        }
        for row in rows {
            matrix.push(row.iter().map(|value| (!value.is_null()).then(|| display_cell_value(value))).collect());
        }
        Self { text: text.into(), rows: matrix }
    }
}

/// `displayCellValue` (`lib/dataGrid/cellValue.ts:6`).
pub fn display_cell_value(value: &Value) -> String {
    match value {
        Value::Null => "NULL".into(),
        Value::Bool(flag) => flag.to_string(),
        Value::String(text) => text.clone(),
        Value::Number(_) => super::coercion::cell_editor_text(Some(value), None, None),
        Value::Array(_) | Value::Object(_) => serde_json::to_string(value).unwrap_or_default(),
    }
}

/// `parseClipboardTable`: CRLF and CR become LF, one trailing LF is dropped, rows split on LF and
/// cells on TAB. Empty text is one empty cell.
fn parse_clipboard_table(text: &str) -> Vec<Vec<Option<String>>> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let normalized = normalized.strip_suffix('\n').unwrap_or(&normalized);
    if normalized.is_empty() {
        return vec![vec![Some(String::new())]];
    }
    normalized.split('\n').map(|row| row.split('\t').map(|cell| Some(cell.to_owned())).collect()).collect()
}

/// `parseDataGridClipboard`.
pub fn parse_clipboard(text: &str, internal: Option<&InternalClipboard>) -> Vec<Vec<Option<String>>> {
    match internal {
        Some(copy) if copy.text == text => copy.rows.clone(),
        _ => parse_clipboard_table(text),
    }
}

/// `DataGridPasteCell`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PasteCell {
    pub row_offset: usize,
    pub column_offset: usize,
    pub value: Option<String>,
}

/// `planDataGridPaste`: the matrix clipped to `max_rows` x `max_columns`. A bound of 0 or less
/// (a start cell past the grid edge) plans nothing.
pub fn plan_paste_cells(rows: &[Vec<Option<String>>], max_rows: isize, max_columns: isize) -> Vec<PasteCell> {
    if max_rows <= 0 || max_columns <= 0 {
        return Vec::new();
    }
    let mut cells = Vec::new();
    for (row_offset, row) in rows.iter().take(max_rows as usize).enumerate() {
        for (column_offset, value) in row.iter().take(max_columns as usize).enumerate() {
            cells.push(PasteCell { row_offset, column_offset, value: value.clone() });
        }
    }
    cells
}

/// The grid's size in display coordinates: rows shown, visible columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub rows: usize,
    pub cols: usize,
}

/// A matrix pasted at `anchor`: clipped to `bounds`, and only the cells `editable` accepts apply
/// (the grid skips a cell it cannot edit and keeps going, `DataGrid.vue:7950-7955`).
pub fn plan_paste(
    matrix: &[Vec<Option<String>>],
    anchor: CellPos,
    bounds: Bounds,
    editable: &dyn Fn(CellPos) -> bool,
) -> Vec<(CellPos, Option<String>)> {
    let max_rows = bounds.rows as isize - anchor.row as isize;
    let max_columns = bounds.cols as isize - anchor.col as isize;
    plan_paste_cells(matrix, max_rows, max_columns)
        .into_iter()
        .filter_map(|cell| {
            let pos = CellPos::new(anchor.row + cell.row_offset, anchor.col + cell.column_offset);
            editable(pos).then_some((pos, cell.value))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(rows: &[&[&str]]) -> Vec<Vec<Option<String>>> {
        rows.iter().map(|row| row.iter().map(|cell| Some((*cell).to_owned())).collect()).collect()
    }

    #[test]
    fn external_text_splits_on_tabs_and_newlines() {
        assert_eq!(parse_clipboard("a\tb\r\nc\td\r\n", None), grid(&[&["a", "b"], &["c", "d"]]));
        assert_eq!(parse_clipboard("", None), grid(&[&[""]]));
        assert_eq!(parse_clipboard("x\n", None), grid(&[&["x"]]));
    }

    #[test]
    fn internal_copy_round_trips_the_logical_matrix() {
        let rows = vec![vec![Value::from("a\tb"), Value::from("c\nd")], vec![Value::Null, Value::from(1)]];
        let copy = InternalClipboard::new("a b\tc", &rows, None);
        let parsed = parse_clipboard("a b\tc", Some(&copy));
        assert_eq!(parsed[0], vec![Some("a\tb".into()), Some("c\nd".into())]);
        assert_eq!(parsed[1], vec![None, Some("1".into())]);
        assert_eq!(parse_clipboard("a b\tc!", Some(&copy)), grid(&[&["a b", "c!"]]));
    }

    #[test]
    fn paste_is_clipped_and_skips_readonly_cells() {
        let matrix = grid(&[&["a", "b", "c"], &["d", "e", "f"]]);
        let planned = plan_paste(&matrix, CellPos::new(1, 1), Bounds { rows: 3, cols: 3 }, &|pos| pos.col != 2);
        let values: Vec<_> = planned.iter().map(|(pos, value)| (pos.row, pos.col, value.clone().unwrap())).collect();
        assert_eq!(values, vec![(1, 1, "a".to_owned()), (2, 1, "d".to_owned())]);
        assert!(plan_paste(&matrix, CellPos::new(3, 0), Bounds { rows: 3, cols: 3 }, &|_| true).is_empty());
    }
}
