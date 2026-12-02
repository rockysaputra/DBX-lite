//! Compact storage for the rows of one result (owner feedback FB8: a 100,000-row `SELECT *`
//! peaked near 300 MB).
//!
//! dbx-core hands back `Vec<Vec<serde_json::Value>>`. With the features this workspace builds
//! serde_json with (`preserve_order`, `arbitrary_precision`, switched on by dbx-core and unified
//! across the build) that costs, per cell:
//!
//! - `size_of::<Value>()` bytes inline in the row's `Vec<Value>` (72 or 80: the `Object` variant
//!   holds an `IndexMap`), whatever the cell holds, NULL included;
//! - a heap block for every string, and for every number too: `arbitrary_precision` keeps a
//!   number as its decimal text in a `String`.
//!
//! [`CompactRows`] keeps the same information as bytes: one tag byte per cell, plus a length and
//! the UTF-8 text for strings, numbers (their exact decimal text) and arrays/objects (compact
//! JSON). NULL and booleans are the tag byte alone. A row is a run of such cells; a table of row
//! end offsets finds it. Nothing is capped or rounded, so copy, export and edit still see the
//! full value; only the display path caps it (`cell_text`, `CELL_MAX_CHARS`).
//!
//! Reading a cell scans its row from the start (`O(column)` skips of a tag and a varint), which
//! is cheap for the few hundred cells a frame draws and keeps the per-cell overhead at the tag.
//! Ragged rows need nothing extra: a row simply ends where its bytes end.
//!
//! [`CompactResult`] is `dbx_core::types::QueryResult` with `rows` replaced by [`CompactRows`].
//! It holds no GPUI types and is built once, on conversion, by consuming the original so each
//! source row is freed as soon as it has been encoded.

use std::fmt;
use std::io::Write as _;

use dbx_core::types::{QueryMessage, QueryResult, SpatialColumn};
use serde::ser::{Serialize, SerializeSeq, Serializer};
use serde_json::Value;

const TAG_NULL: u8 = 0;
const TAG_FALSE: u8 = 1;
const TAG_TRUE: u8 = 2;
/// Length-prefixed: the number's decimal text exactly as serde_json holds it.
const TAG_NUMBER: u8 = 3;
/// Length-prefixed UTF-8 text.
const TAG_STRING: u8 = 4;
/// Length-prefixed compact JSON of an array or object.
const TAG_JSON: u8 = 5;

/// One decoded cell, borrowing from the row storage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellRef<'a> {
    Null,
    Bool(bool),
    /// The decimal text of a JSON number (`"42"`, `"1.50"`, `"9007199254740993"`).
    Number(&'a str),
    Str(&'a str),
    /// Compact JSON text of an array or object.
    Json(&'a str),
}

impl CellRef<'_> {
    /// The `serde_json::Value` this cell was encoded from.
    pub fn to_value(self) -> Value {
        match self {
            CellRef::Null => Value::Null,
            CellRef::Bool(flag) => Value::Bool(flag),
            CellRef::Str(text) => Value::String(text.to_owned()),
            // Both texts came out of serde_json, so parsing them back cannot fail; the fallback
            // only keeps a corrupt cell visible instead of panicking.
            CellRef::Number(text) | CellRef::Json(text) => {
                serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_owned()))
            }
        }
    }
}

fn put_varint(out: &mut Vec<u8>, mut value: usize) {
    while value >= 0x80 {
        out.push((value & 0x7f) as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn split_varint(bytes: &[u8]) -> Option<(usize, &[u8])> {
    let mut value = 0usize;
    for (index, &byte) in bytes.iter().enumerate().take(10) {
        value |= usize::from(byte & 0x7f) << (7 * index);
        if byte & 0x80 == 0 {
            return Some((value, &bytes[index + 1..]));
        }
    }
    None
}

/// The first cell of `bytes` and what follows it.
fn split_cell(bytes: &[u8]) -> Option<(CellRef<'_>, &[u8])> {
    let (&tag, rest) = bytes.split_first()?;
    match tag {
        TAG_NULL => Some((CellRef::Null, rest)),
        TAG_FALSE => Some((CellRef::Bool(false), rest)),
        TAG_TRUE => Some((CellRef::Bool(true), rest)),
        TAG_NUMBER | TAG_STRING | TAG_JSON => {
            let (len, rest) = split_varint(rest)?;
            let (payload, rest) = rest.split_at_checked(len)?;
            let text = std::str::from_utf8(payload).ok()?;
            let cell = match tag {
                TAG_NUMBER => CellRef::Number(text),
                TAG_STRING => CellRef::Str(text),
                _ => CellRef::Json(text),
            };
            Some((cell, rest))
        }
        _ => None,
    }
}

/// What follows the first cell of `bytes`, without decoding its text.
fn skip_cell(bytes: &[u8]) -> Option<&[u8]> {
    let (&tag, rest) = bytes.split_first()?;
    match tag {
        TAG_NULL | TAG_FALSE | TAG_TRUE => Some(rest),
        TAG_NUMBER | TAG_STRING | TAG_JSON => {
            let (len, rest) = split_varint(rest)?;
            rest.get(len..)
        }
        _ => None,
    }
}

/// The cells of one row, in column order. Ends at the row's last cell, so a short row yields
/// fewer cells than the result has columns.
#[derive(Clone)]
pub struct RowCells<'a> {
    rest: &'a [u8],
}

impl<'a> Iterator for RowCells<'a> {
    type Item = CellRef<'a>;

    fn next(&mut self) -> Option<CellRef<'a>> {
        let (cell, rest) = split_cell(self.rest)?;
        self.rest = rest;
        Some(cell)
    }
}

/// The rows of a result as bytes. See the module docs for the layout.
#[derive(Default)]
pub struct CompactRows {
    data: Vec<u8>,
    /// `ends[i]` is where row `i` ends in `data`; it starts where row `i - 1` ends.
    ends: Vec<usize>,
}

impl CompactRows {
    /// Encodes `rows`, freeing each source row as soon as it is encoded.
    pub fn from_values(rows: Vec<Vec<Value>>) -> Self {
        let mut out = CompactRows { data: Vec::new(), ends: Vec::with_capacity(rows.len()) };
        for row in rows {
            out.push_row(&row);
        }
        out.data.shrink_to_fit();
        out.ends.shrink_to_fit();
        out
    }

    pub fn len(&self) -> usize {
        self.ends.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }

    /// Bytes held on the heap (capacity, not just use).
    pub fn heap_bytes(&self) -> usize {
        self.data.capacity() + self.ends.capacity() * size_of::<usize>()
    }

    /// The cells of `row` (empty past the last row).
    pub fn row(&self, row: usize) -> RowCells<'_> {
        let bytes = row
            .checked_sub(1)
            .map_or(Some(0), |before| self.ends.get(before).copied())
            .zip(self.ends.get(row).copied())
            .and_then(|(start, end)| self.data.get(start..end))
            .unwrap_or_default();
        RowCells { rest: bytes }
    }

    /// A hash of `row`'s encoded cells: equal rows (the same values in the same order) hash
    /// alike. The refresh restore identifies rows by their content with it (`rowIdentityKey`).
    pub(crate) fn row_hash(&self, row: usize) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.row(row).rest.hash(&mut hasher);
        hasher.finish()
    }

    /// Every row's cells, in order.
    pub fn iter_rows(&self) -> impl Iterator<Item = RowCells<'_>> {
        (0..self.len()).map(|row| self.row(row))
    }

    /// The cell at `(row, col)`; `None` past the last row or past a short row's last cell.
    pub fn cell(&self, row: usize, col: usize) -> Option<CellRef<'_>> {
        let mut cells = self.row(row);
        for _ in 0..col {
            cells.rest = skip_cell(cells.rest)?;
        }
        cells.next()
    }

    /// The cell at `(row, col)` as an owned `Value`.
    pub fn value(&self, row: usize, col: usize) -> Option<Value> {
        self.cell(row, col).map(CellRef::to_value)
    }

    fn push_row(&mut self, row: &[Value]) {
        for value in row {
            self.push_cell(value);
        }
        self.ends.push(self.data.len());
    }

    fn push_cell(&mut self, value: &Value) {
        match value {
            Value::Null => self.data.push(TAG_NULL),
            Value::Bool(false) => self.data.push(TAG_FALSE),
            Value::Bool(true) => self.data.push(TAG_TRUE),
            Value::String(text) => {
                self.data.push(TAG_STRING);
                put_varint(&mut self.data, text.len());
                self.data.extend_from_slice(text.as_bytes());
            }
            Value::Number(number) => self.push_written(TAG_NUMBER, |out| {
                let _ = write!(out, "{number}");
            }),
            Value::Array(_) | Value::Object(_) => self.push_written(TAG_JSON, |out| {
                let _ = serde_json::to_writer(out, &JsSafeJson(value));
            }),
        }
    }

    /// Writes `tag`, a length and the bytes `write` appends, without a scratch buffer: one byte
    /// is reserved for the length and widened afterwards in the rare case it needs more.
    fn push_written(&mut self, tag: u8, write: impl FnOnce(&mut Vec<u8>)) {
        self.data.push(tag);
        let len_at = self.data.len();
        self.data.push(0);
        write(&mut self.data);
        let len = self.data.len() - len_at - 1;
        if len < 0x80 {
            self.data[len_at] = len as u8;
        } else {
            let mut prefix = Vec::with_capacity(10);
            put_varint(&mut prefix, len);
            // The splice is applied when the iterator drops.
            drop(self.data.splice(len_at..=len_at, prefix));
        }
    }
}

/// `Number.MAX_SAFE_INTEGER`.
const JS_MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// A JSON cell as Tauri's transport sends it: an integer outside the JS safe range, also nested in
/// an array or object, is a decimal string (`JsSafeCell` in dbx-core's `types.rs`), so a JSON
/// cell shows `{"n":"9007199254740993"}` where the driver read `{"n":9007199254740993}`. A
/// top-level integer is quoted by the driver already.
struct JsSafeJson<'a>(&'a Value);

impl serde::Serialize for JsSafeJson<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::{SerializeMap, SerializeSeq};
        match self.0 {
            Value::Number(number) => {
                if let Some(value) = number.as_i64() {
                    if !(-JS_MAX_SAFE_INTEGER..=JS_MAX_SAFE_INTEGER).contains(&value) {
                        return serializer.serialize_str(&value.to_string());
                    }
                } else if let Some(value) = number.as_u64() {
                    if value > JS_MAX_SAFE_INTEGER as u64 {
                        return serializer.serialize_str(&value.to_string());
                    }
                }
                self.0.serialize(serializer)
            }
            Value::Array(values) => {
                let mut seq = serializer.serialize_seq(Some(values.len()))?;
                for value in values {
                    seq.serialize_element(&JsSafeJson(value))?;
                }
                seq.end()
            }
            Value::Object(entries) => {
                let mut map = serializer.serialize_map(Some(entries.len()))?;
                for (key, value) in entries {
                    map.serialize_entry(key, &JsSafeJson(value))?;
                }
                map.end()
            }
            _ => self.0.serialize(serializer),
        }
    }
}

impl Drop for CompactRows {
    /// A big result being replaced or cleared (the pane drops its last `Arc`) frees megabytes the
    /// allocator may keep in the process footprint. The buffers are freed here, before the fields
    /// would be, and then the pages are released from a worker thread (never on this one, which can
    /// be the UI thread). Small results do nothing.
    fn drop(&mut self) {
        let freed = self.heap_bytes();
        if !crate::memory::worth_releasing(freed) {
            return;
        }
        drop(std::mem::take(&mut self.data));
        drop(std::mem::take(&mut self.ends));
        crate::memory::release_after_free_in_background(freed);
    }
}

impl fmt::Debug for CompactRows {
    /// Sizes only: a result's cells are user data and can be megabytes.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CompactRows").field("rows", &self.len()).field("bytes", &self.data.len()).finish()
    }
}

/// A row as a JSON array of the values it was encoded from.
struct RowSeq<'a>(RowCells<'a>);

impl Serialize for RowSeq<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(None)?;
        for cell in self.0.clone() {
            seq.serialize_element(&cell.to_value())?;
        }
        seq.end()
    }
}

/// The rows as the JSON array of arrays dbx-core's `QueryResult` serialises (parity tests).
impl Serialize for CompactRows {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.len()))?;
        for row in self.iter_rows() {
            seq.serialize_element(&RowSeq(row))?;
        }
        seq.end()
    }
}

/// The inverse of the `Serialize` impl: a JSON array of row arrays read straight into compact bytes
/// (the result runtime cache, P2.7 Task 7). Each cell is read as one `Value` and encoded at once, so
/// the rows never exist as `Vec<Vec<Value>>`; numbers keep their exact text (`arbitrary_precision`).
impl<'de> serde::Deserialize<'de> for CompactRows {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::{DeserializeSeed, SeqAccess, Visitor};

        struct RowSeed<'a>(&'a mut CompactRows);

        impl<'de> DeserializeSeed<'de> for RowSeed<'_> {
            type Value = ();

            fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
                deserializer.deserialize_seq(self)
            }
        }

        impl<'de> Visitor<'de> for RowSeed<'_> {
            type Value = ();

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a row array")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
                while let Some(cell) = seq.next_element::<Value>()? {
                    self.0.push_cell(&cell);
                }
                self.0.ends.push(self.0.data.len());
                Ok(())
            }
        }

        struct RowsVisitor;

        impl<'de> Visitor<'de> for RowsVisitor {
            type Value = CompactRows;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an array of row arrays")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<CompactRows, A::Error> {
                let mut rows = CompactRows { data: Vec::new(), ends: Vec::with_capacity(seq.size_hint().unwrap_or(0)) };
                while seq.next_element_seed(RowSeed(&mut rows))?.is_some() {}
                rows.data.shrink_to_fit();
                rows.ends.shrink_to_fit();
                Ok(rows)
            }
        }

        deserializer.deserialize_seq(RowsVisitor)
    }
}

/// `dbx_core::types::QueryResult` with its rows compacted. What the result model, the grid and
/// the result pane share through an `Arc`.
#[derive(Debug)]
pub struct CompactResult {
    pub columns: Vec<String>,
    pub column_types: Vec<String>,
    pub column_sortables: Vec<bool>,
    pub spatial_columns: Vec<SpatialColumn>,
    pub spatial_values: Vec<Vec<Option<u32>>>,
    pub rows: CompactRows,
    pub affected_rows: u64,
    pub execution_time_ms: u128,
    pub truncated: bool,
    pub session_id: Option<String>,
    pub has_more: bool,
    pub elasticsearch_raw_body: Option<String>,
    pub messages: Vec<QueryMessage>,
}

impl From<QueryResult> for CompactResult {
    /// Consumes `result`: its rows are encoded and freed one by one. Destructured in full, so a
    /// field added to `QueryResult` stops this build until it is carried over.
    fn from(result: QueryResult) -> Self {
        let QueryResult {
            columns,
            column_types,
            column_sortables,
            spatial_columns,
            spatial_values,
            rows,
            affected_rows,
            execution_time_ms,
            truncated,
            session_id,
            has_more,
            elasticsearch_raw_body,
            messages,
        } = result;
        CompactResult {
            columns,
            column_types,
            column_sortables,
            spatial_columns,
            spatial_values,
            rows: CompactRows::from_values(rows),
            affected_rows,
            execution_time_ms,
            truncated,
            session_id,
            has_more,
            elasticsearch_raw_body,
            messages,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::super::cell_text::{cell_text_for_column, cell_text_for_ref, CELL_MAX_CHARS};
    use super::*;

    fn parse(text: &str) -> Value {
        serde_json::from_str(text).expect("json")
    }

    /// One of every kind of cell, including the shapes that stress the encoding: an empty
    /// string, multi-byte text, lengths that need a two-byte varint, a long number.
    fn every_kind() -> Vec<Value> {
        vec![
            Value::Null,
            json!(true),
            json!(false),
            parse("42"),
            parse("-7"),
            parse("1.50"),
            parse("9007199254740993"),
            parse(&format!("1{}", "0".repeat(150))),
            json!(""),
            json!("plain"),
            json!("h\u{e9}llo \u{2713} \u{1F600}"),
            json!("line one\nline two"),
            json!("x".repeat(300)),
            json!([1, {"a": null}, "s"]),
            parse(r#"{"b": 1, "a": [1.0, "x", null]}"#),
        ]
    }

    #[test]
    fn every_kind_of_cell_round_trips() {
        let row = every_kind();
        let rows = CompactRows::from_values(vec![row.clone(), row.clone()]);
        assert_eq!(rows.len(), 2);
        for r in 0..2 {
            for (c, expected) in row.iter().enumerate() {
                assert_eq!(rows.value(r, c).as_ref(), Some(expected), "row {r} col {c}");
            }
            assert_eq!(rows.row(r).count(), row.len());
        }
        // Number text is kept exactly, not re-rendered as an f64.
        assert_eq!(rows.cell(0, 5), Some(CellRef::Number("1.50")));
        assert_eq!(rows.cell(0, 6), Some(CellRef::Number("9007199254740993")));
        assert_eq!(rows.cell(0, 8), Some(CellRef::Str("")));
    }

    #[test]
    fn missing_cells_are_none_and_rows_may_be_ragged() {
        let rows = CompactRows::from_values(vec![vec![json!(1)], vec![], vec![json!(1), json!(2), json!(3)]]);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows.cell(0, 0), Some(CellRef::Number("1")));
        assert_eq!(rows.cell(0, 1), None, "past a short row");
        assert_eq!(rows.cell(1, 0), None, "an empty row");
        assert_eq!(rows.cell(2, 2), Some(CellRef::Number("3")));
        assert_eq!(rows.cell(3, 0), None, "past the last row");
        assert_eq!(rows.row(3).count(), 0);
        assert!(CompactRows::default().is_empty());
        assert_eq!(CompactRows::default().cell(0, 0), None);
    }

    /// The grid must show what it showed from the `Value`: same text for every kind of cell, in
    /// plain and binary columns.
    #[test]
    fn display_text_matches_the_value_path() {
        let mut row = every_kind();
        row.push(json!("0x0102"));
        row.push(json!(format!("0x{}", "ab".repeat(40))));
        let rows = CompactRows::from_values(vec![row.clone()]);
        for (c, value) in row.iter().enumerate() {
            for column_type in [None, Some("varchar"), Some("bytea")] {
                let cell = rows.cell(0, c).expect("cell");
                assert_eq!(
                    cell_text_for_ref(cell, column_type, CELL_MAX_CHARS),
                    cell_text_for_column(value, column_type, CELL_MAX_CHARS),
                    "col {c} as {column_type:?}"
                );
            }
        }
    }

    /// FB8's arithmetic, per row of a 12-column table of ids, names, dates and timestamps: the
    /// bytes of a compact row against the inline `Vec<Value>` buffer alone (the strings' own heap
    /// blocks come on top of that for `Value`).
    #[test]
    fn a_compact_row_is_a_fraction_of_the_value_buffer() {
        let customer = |i: usize| -> Vec<Value> {
            vec![
                parse(&i.to_string()),
                json!(format!("Fajar Pratama {i}")),
                json!(format!("customer{i}@example.com")),
                json!(format!("08{i:010}")),
                json!("Female"),
                json!("1994-10-10"),
                json!("Jakarta"),
                json!("Jawa Barat"),
                json!("2026-06-11 02:25:30"),
                Value::Null,
                parse("1250000.00"),
                json!(true),
            ]
        };
        let n = 1_000;
        let rows = CompactRows::from_values((0..n).map(customer).collect());
        let columns = 12;

        let value_buffer = n * columns * size_of::<Value>();
        // serde_json's `preserve_order` (dbx-core) makes `Value` 64+ bytes; without it 32.
        let required_ratio = if size_of::<Value>() >= 64 { 4 } else { 1 };
        assert!(
            rows.heap_bytes() * required_ratio < value_buffer,
            "compact {} B vs Value buffer {} B for {n} rows",
            rows.heap_bytes(),
            value_buffer
        );
        // About 175 B a row here: tag, length and text per cell, 8 B for the row's end offset.
        assert!(rows.heap_bytes() / n < 256, "{} B per row", rows.heap_bytes() / n);
    }

    #[test]
    fn serialises_as_array_of_arrays() {
        let rows = CompactRows::from_values(vec![vec![json!(1), json!("a"), Value::Null], vec![json!([1, 2])]]);
        assert_eq!(serde_json::to_value(&rows).unwrap(), json!([[1, "a", null], [[1, 2]]]));
    }

    #[test]
    fn debug_shows_sizes_not_cells() {
        let rows = CompactRows::from_values(vec![vec![json!("secret-cell-text")]]);
        let text = format!("{rows:?}");
        assert!(text.contains("rows: 1") && !text.contains("secret"), "{text}");
    }

    #[test]
    fn conversion_carries_every_field_and_shares_by_arc() {
        let source: QueryResult = serde_json::from_value(json!({
            "columns": ["a", "b"],
            "column_types": ["int4", "text"],
            "rows": [[1, "x"], [2, null]],
            "affected_rows": 7,
            "execution_time_ms": 12,
            "truncated": true,
            "has_more": true,
            "messages": [{"severity": "NOTICE", "message": "hi"}],
        }))
        .unwrap();
        let result = Arc::new(CompactResult::from(source));
        assert_eq!(result.columns, ["a", "b"]);
        assert_eq!(result.column_types, ["int4", "text"]);
        assert_eq!((result.affected_rows, result.execution_time_ms), (7, 12));
        assert!(result.truncated && result.has_more);
        assert_eq!(result.messages.len(), 1);
        assert_eq!(result.rows.len(), 2);
        assert_eq!(result.rows.value(1, 1), Some(Value::Null));

        // The grid, the summary and the pane all hold this one allocation.
        let shared = result.clone();
        assert!(Arc::ptr_eq(&shared, &result));
        assert_eq!(Arc::strong_count(&result), 2);
    }
}
