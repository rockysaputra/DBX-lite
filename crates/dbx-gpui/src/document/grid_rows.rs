//! Documents to grid rows (pure): `documentGridColumns`, `documentGridRow` (MongoDB branch),
//! `commitLoadedDocuments` and the `gridResult` shape (`DocumentBrowser.vue:519-607`).
//!
//! Called from a background task: nothing here touches GPUI. Numbers keep their literals (`serde_json`
//! with `arbitrary_precision`), so a big integer survives into the cell.

use serde_json::Value;

use super::values::{document_id_for_grid, grid_column_types, grid_value};
use crate::grid::{CompactResult, CompactRows};

/// The grid's columns, types and rows for one page of documents.
#[derive(Clone, PartialEq)]
pub struct GridRows {
    pub columns: Vec<String>,
    pub column_types: Vec<String>,
    pub rows: Vec<Vec<Value>>,
}

/// Counts only: the column names and every cell are document content (Global Constraints).
impl std::fmt::Debug for GridRows {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GridRows")
            .field("columns", &self.columns.len())
            .field("column_types", &self.column_types.len())
            .field("rows", &self.rows.len())
            .finish()
    }
}

/// `documentGridColumns` (`DB:519-528`): `_id` first, then every other key in first-seen order.
pub fn document_grid_columns(docs: &[Value]) -> Vec<String> {
    let mut columns = vec!["_id".to_string()];
    for doc in docs {
        let Some(map) = doc.as_object() else { continue };
        for key in map.keys() {
            if key != "_id" && !columns.iter().any(|column| column == key) {
                columns.push(key.clone());
            }
        }
    }
    columns
}

/// `documentGridRow` for MongoDB (`DB:530-544`). A missing field is the empty string, an explicit null is
/// [`super::values::GRID_NULL`], `_id` goes through [`document_id_for_grid`], objects and arrays become
/// compact JSON text.
pub fn document_grid_row(doc: &Value, columns: &[String]) -> Vec<Value> {
    columns
        .iter()
        .map(|column| {
            let Some(raw) = doc.get(column) else { return Value::String(String::new()) };
            let value = grid_value(raw);
            if column == "_id" {
                return document_id_for_grid(&value);
            }
            match value {
                Value::Object(_) | Value::Array(_) => Value::String(serde_json::to_string(&value).unwrap_or_default()),
                // An integer literal beyond 64 bits has no exact cell number: its digits stay as text (the backend's
                // `JsSafeCell` does the same for unsafe integers).
                Value::Number(ref number) if number.as_i64().is_none() && number.as_u64().is_none() => {
                    let text = number.to_string();
                    if text.bytes().all(|byte| byte.is_ascii_digit() || byte == b'-') {
                        Value::String(text)
                    } else {
                        value
                    }
                }
                other => other,
            }
        })
        .collect()
}

/// `commitLoadedDocuments` (`DB:550-578`) for one page. An empty page keeps the established columns (the
/// grid reads no columns as "no query has completed"); a never-loaded empty collection reports `["_id"]`.
/// `column_types` of a kept set are blank here: the caller keeps its own.
pub fn commit_loaded_documents(docs: &[Value], previous_columns: &[String]) -> GridRows {
    let established = !previous_columns.is_empty();
    if docs.is_empty() && established {
        return GridRows {
            columns: previous_columns.to_vec(),
            column_types: vec![String::new(); previous_columns.len()],
            rows: Vec::new(),
        };
    }
    let columns = document_grid_columns(docs);
    let column_types = grid_column_types(docs, &columns);
    let rows = docs.iter().map(|doc| document_grid_row(doc, &columns)).collect();
    GridRows { columns, column_types, rows }
}

/// The `gridResult` computed (`DB:581-607`) as the grid's shared result.
pub fn to_compact_result(rows: GridRows, elapsed_ms: u128) -> CompactResult {
    let GridRows { columns, column_types, rows } = rows;
    CompactResult {
        columns,
        column_types,
        column_sortables: Vec::new(),
        spatial_columns: Vec::new(),
        spatial_values: Vec::new(),
        rows: CompactRows::from_values(rows),
        affected_rows: 0,
        execution_time_ms: elapsed_ms,
        truncated: false,
        session_id: None,
        has_more: false,
        elasticsearch_raw_body: None,
        messages: Vec::new(),
    }
}
