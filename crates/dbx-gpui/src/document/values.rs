//! MongoDB cell values of the collection grid (`lib/mongo/mongoDocumentValues.ts`, "DBX"): input parsing,
//! the grid codec for BSON null and reserved strings, update / insert / copy documents, shell literals
//! and `_id` forms. Pure, no GPUI.
//!
//! Numbers stay lossless: a document is a `serde_json::Value` (`arbitrary_precision`), integers are parsed
//! as `i128` from their literal and a decimal goes through `f64` only where Vue's `Number(text)` does,
//! spelled by [`js_number_string`]. The copy-update builders (`buildMongoCopyUpdateDocument`, P5.7 R13) are
//! not ported.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::grid::edit::coercion::js_number_string;
use crate::widgets::json_editor::source::parse_json_lossless;

/// `MONGO_DOCUMENT_GRID_PREFIX`: internal to the collection grid.
pub const GRID_PREFIX: &str = "\u{0}dbx:mongo-document-grid:";
/// `MONGO_DOCUMENT_GRID_NULL`: an explicit BSON null (an empty cell is a missing field).
pub const GRID_NULL: &str = "\u{0}dbx:mongo-document-grid:null";
const GRID_ESCAPED_STRING_PREFIX: &str = "\u{0}dbx:mongo-document-grid:string:";

const MAX_SAFE: i128 = 9_007_199_254_740_991;
const MIN_INT64: i128 = -9_223_372_036_854_775_808;
const MAX_INT64: i128 = 9_223_372_036_854_775_807;

const EXTENDED_JSON_VALUE_TYPES: [(&str, &str); 16] = [
    ("$binary", "binary"),
    ("$code", "javascript"),
    ("$date", "date"),
    ("$dbPointer", "dbPointer"),
    ("$maxKey", "maxKey"),
    ("$minKey", "minKey"),
    ("$numberDecimal", "decimal128"),
    ("$numberDouble", "double"),
    ("$numberInt", "int32"),
    ("$numberLong", "int64"),
    ("$oid", "objectId"),
    ("$regularExpression", "regex"),
    ("$symbol", "symbol"),
    ("$timestamp", "timestamp"),
    ("$undefined", "undefined"),
    ("$uuid", "uuid"),
];

// ---------------------------------------------------------------------------------------------
// JS text helpers
// ---------------------------------------------------------------------------------------------

/// The characters JS `String.prototype.trim` and `\s` strip (not Rust's `char::is_whitespace`: U+0085 is
/// not JS whitespace and U+FEFF is).
fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

pub(super) fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

/// `JSON.stringify(string)`.
fn json_string(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into())
}

/// A number the way a literal keeps it: an integer literal verbatim (lossless), anything else as the JS
/// double text (`String(n)`).
fn number_text(number: &serde_json::Number) -> String {
    let token = number.to_string();
    if token.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
        return token;
    }
    token.parse::<f64>().map(js_number_string).unwrap_or(token)
}

/// `String(value)` of a scalar input value.
fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number_text(number),
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| if item.is_null() { String::new() } else { js_string(item) })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}

/// A finite JS double as a JSON number (`JSON.stringify` writes a non-finite one as `null`).
fn number_from_f64(number: f64) -> Value {
    if !number.is_finite() {
        return Value::Null;
    }
    serde_json::from_str(&js_number_string(number)).unwrap_or(Value::Null)
}

fn single_key_object(key: &str, value: Value) -> Value {
    let mut map = Map::new();
    map.insert(key.to_string(), value);
    Value::Object(map)
}

/// `^(?:prefix)\(\s*(["'])(.+)\1\s*\)$` on trimmed text; the quoted inner text.
fn quoted_call<'a>(text: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    let rest = prefixes.iter().find_map(|prefix| text.strip_prefix(prefix))?;
    let rest = rest.trim_start_matches(is_js_whitespace);
    let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let rest = rest[1..].strip_suffix(')')?;
    let rest = rest.trim_end_matches(is_js_whitespace);
    let inner = rest.strip_suffix(quote)?;
    (!inner.is_empty()).then_some(inner)
}

fn is_integer_text(text: &str) -> bool {
    let digits = text.strip_prefix('-').unwrap_or(text);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn is_decimal_text(text: &str) -> bool {
    let digits = text.strip_prefix('-').unwrap_or(text);
    match digits.split_once('.') {
        Some((int, frac)) => {
            !int.is_empty()
                && !frac.is_empty()
                && int.bytes().all(|b| b.is_ascii_digit())
                && frac.bytes().all(|b| b.is_ascii_digit())
        }
        None => false,
    }
}

fn is_object_id(text: &str) -> bool {
    text.len() == 24 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `mongoShellDateToExtendedJson`: `ISODate("...")` / `new Date('...')` text becomes `{"$date": ...}`.
fn shell_date_to_extended_json(value: Value) -> Value {
    let Value::String(text) = &value else { return value };
    let trimmed = js_trim(text);
    match quoted_call(trimmed, &["ISODate(", "new Date("]) {
        Some(inner) if !inner.contains(['\n', '\r', '\u{2028}', '\u{2029}']) => {
            single_key_object("$date", Value::String(inner.to_string()))
        }
        _ => value,
    }
}

/// `mongoShellNumberLongToExtendedJson`.
fn shell_number_long(trimmed: &str) -> Option<Value> {
    let inner = quoted_call(trimmed, &["NumberLong("])?;
    is_integer_text(inner).then(|| single_key_object("$numberLong", Value::String(inner.to_string())))
}

// ---------------------------------------------------------------------------------------------
// Column types and input values
// ---------------------------------------------------------------------------------------------

fn object_keys(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

/// `mongoExtendedJsonValueType` (DBX:44-49): the BSON scalar an extended JSON wrapper stands for.
pub fn extended_json_value_type(value: &Value) -> Option<&'static str> {
    let map = object_keys(value)?;
    if map.len() == 2 && map.contains_key("$code") && map.contains_key("$scope") {
        return Some("javascript");
    }
    if map.len() != 1 {
        return None;
    }
    let key = map.keys().next()?;
    EXTENDED_JSON_VALUE_TYPES.iter().find(|(name, _)| name == key).map(|(_, kind)| *kind)
}

fn numeric_value_type(value: &Value) -> Option<&'static str> {
    if value.is_number() {
        return Some("number");
    }
    let map = object_keys(value)?;
    if map.len() != 1 {
        return None;
    }
    let (key, inner) = map.iter().next()?;
    if !inner.is_string() {
        return None;
    }
    match key.as_str() {
        "$numberInt" => Some("int32"),
        "$numberLong" => Some("int64"),
        "$numberDouble" => Some("double"),
        "$numberDecimal" => Some("decimal128"),
        _ => None,
    }
}

/// `mongoDocumentGridColumnTypes` (DBX:68-80): `""`, `"number"`, `"int32"`, `"int64"`, `"double"` or
/// `"decimal128"` per column; mixed numeric kinds are `"number"`, any other value makes the column `""`.
pub fn grid_column_types(documents: &[Value], columns: &[String]) -> Vec<String> {
    columns
        .iter()
        .map(|column| {
            let mut inferred: Option<&'static str> = None;
            for document in documents {
                let Some(value) = document.get(column) else { continue };
                if value.is_null() {
                    continue;
                }
                let Some(kind) = numeric_value_type(value) else { return String::new() };
                inferred = Some(match inferred {
                    Some(previous) if previous != kind => "number",
                    _ => kind,
                });
            }
            inferred.unwrap_or("").to_string()
        })
        .collect()
}

/// `parseMongoDocumentInputValue` (DBX:89-120). `raw` is a `MongoInputValue` (null, bool, number or
/// string); a string is read as a shell date, `NumberLong("n")`, an integer (beyond +-(2^53-1) and inside
/// int64 it becomes `$numberLong`, beyond int64 it stays the text), a decimal (`Number(text)` through
/// [`js_number_string`]) or JSON-shaped text; anything else stays a string.
pub fn parse_input_value(raw: &Value) -> Value {
    let Value::String(text) = raw else { return raw.clone() };
    let trimmed = js_trim(text);
    if trimmed == "NULL" {
        return Value::Null;
    }
    if trimmed.eq_ignore_ascii_case("true") {
        return Value::Bool(true);
    }
    if trimmed.eq_ignore_ascii_case("false") {
        return Value::Bool(false);
    }
    if trimmed.eq_ignore_ascii_case("null") {
        return Value::Null;
    }
    let as_text = Value::String(trimmed.to_string());
    let date = shell_date_to_extended_json(as_text.clone());
    if date != as_text {
        return date;
    }
    if let Some(long) = shell_number_long(trimmed) {
        return long;
    }
    if is_integer_text(trimmed) {
        return match trimmed.parse::<i128>() {
            Ok(n) if n.abs() <= MAX_SAFE => Value::Number(serde_json::Number::from(n as i64)),
            Ok(n) if (MIN_INT64..=MAX_INT64).contains(&n) => single_key_object("$numberLong", as_text),
            _ => as_text,
        };
    }
    if is_decimal_text(trimmed) {
        return number_from_f64(trimmed.parse::<f64>().unwrap_or(f64::NAN));
    }
    if trimmed.starts_with(['{', '[', '"']) {
        // JSON-shaped text is still valid user data when it is not valid JSON.
        return match parse_json_lossless(trimmed) {
            Ok(value) => shell_date_to_extended_json(value),
            Err(_) => raw.clone(),
        };
    }
    raw.clone()
}

/// `mongoDocumentDisplayValue` (DBX:122-128): `{"$numberLong": "5"}` shows as the text `NumberLong("5")`.
pub fn display_value(value: &Value) -> Value {
    if let Some(map) = value.as_object() {
        if let (1, Some(Value::String(long))) = (map.len(), map.get("$numberLong")) {
            return Value::String(format!("NumberLong({})", json_string(long)));
        }
    }
    value.clone()
}

// ---------------------------------------------------------------------------------------------
// The grid codec
// ---------------------------------------------------------------------------------------------

fn escaped_string(value: &Value) -> Option<&str> {
    value.as_str()?.strip_prefix(GRID_ESCAPED_STRING_PREFIX)
}

fn is_grid_null(value: &Value) -> bool {
    value.as_str() == Some(GRID_NULL)
}

/// `mongoDocumentGridValue` (DBX:136-140): an explicit BSON null becomes [`GRID_NULL`] (an empty cell is a
/// missing field) and a string in the reserved namespace is escaped.
pub fn grid_value(value: &Value) -> Value {
    if value.is_null() {
        return Value::String(GRID_NULL.into());
    }
    if let Some(text) = value.as_str() {
        if text.starts_with(GRID_PREFIX) {
            return Value::String(format!("{GRID_ESCAPED_STRING_PREFIX}{text}"));
        }
    }
    display_value(value)
}

/// `mongoDocumentGridEditorText`: the text a grid editor shows, when customised.
pub fn grid_editor_text(value: &Value) -> Option<String> {
    if is_grid_null(value) {
        return Some("NULL".into());
    }
    escaped_string(value).map(str::to_string)
}

/// `mongoDocumentGridDisplayText`: the custom display text of collection-grid BSON values.
pub fn grid_display_text(value: &Value) -> Option<String> {
    if is_grid_null(value) {
        return Some("NULL".into());
    }
    if let Some(text) = escaped_string(value) {
        return Some(json_string(text));
    }
    (value.as_str() == Some("NULL")).then(|| json_string("NULL"))
}

/// `mongoDocumentGridExternalValue`: restores a grid value before it leaves the grid.
pub fn grid_external_value(value: &Value) -> Value {
    if is_grid_null(value) {
        return Value::Null;
    }
    match escaped_string(value) {
        Some(text) => Value::String(text.to_string()),
        None => value.clone(),
    }
}

/// `mongoDocumentGridInputValue`: keeps encoded clipboard values and escapes other reserved input.
pub fn grid_input_value(text: &str) -> String {
    if text == GRID_NULL || text.starts_with(GRID_ESCAPED_STRING_PREFIX) {
        return text.to_string();
    }
    if text.starts_with(GRID_PREFIX) {
        return format!("{GRID_ESCAPED_STRING_PREFIX}{text}");
    }
    text.to_string()
}

/// `parseMongoExistingFieldInputValue`: a cell over an existing field is read with the original value's
/// type in mind (a string field keeps the text as typed).
fn parse_existing_field_input_value(raw: &Value, original: Option<&Value>) -> Value {
    if is_grid_null(raw) {
        return Value::Null;
    }
    if let Some(text) = escaped_string(raw) {
        return Value::String(text.to_string());
    }
    if matches!(original, Some(Value::String(_))) {
        return match raw {
            Value::String(_) => raw.clone(),
            other => Value::String(js_string(other)),
        };
    }
    parse_input_value(raw)
}

/// A cell of an inserted or copied row: the grid codec first, then input parsing.
fn parse_new_cell(value: &Value) -> Value {
    if is_grid_null(value) {
        return Value::Null;
    }
    match escaped_string(value) {
        Some(text) => Value::String(text.to_string()),
        None => parse_input_value(value),
    }
}

fn field_of<'a>(document: Option<&'a Value>, field: &str) -> Option<&'a Value> {
    document?.as_object()?.get(field)
}

fn column_name(columns: &[String], index: usize) -> Option<&str> {
    columns.get(index).map(String::as_str).filter(|name| !name.is_empty())
}

// ---------------------------------------------------------------------------------------------
// Update, insert and copy documents
// ---------------------------------------------------------------------------------------------

/// `buildMongoUpdateDocument` (DBX:199-215): `$set` for edited cells, `$unset` for cleared ones, `_id` skipped.
pub fn build_update_document(
    changes: &BTreeMap<u16, Value>,
    columns: &[String],
    original: Option<&Value>,
) -> Map<String, Value> {
    let mut set = Map::new();
    let mut unset = Map::new();
    for (index, new_value) in changes {
        let Some(column) = column_name(columns, *index as usize) else { continue };
        if column == "_id" {
            continue;
        }
        if new_value.is_null() {
            unset.insert(column.to_string(), Value::String(String::new()));
        } else {
            set.insert(column.to_string(), parse_existing_field_input_value(new_value, field_of(original, column)));
        }
    }
    let mut document = Map::new();
    if !set.is_empty() {
        document.insert("$set".into(), Value::Object(set));
    }
    if !unset.is_empty() {
        document.insert("$unset".into(), Value::Object(unset));
    }
    document
}

/// `applyMongoGridChangesToDocument`: the document as it reads after the grid changes.
pub fn apply_grid_changes_to_document(document: &Value, changes: &BTreeMap<u16, Value>, columns: &[String]) -> Value {
    let Some(source) = document.as_object() else { return document.clone() };
    let mut updated = source.clone();
    for (index, new_value) in changes {
        let Some(column) = column_name(columns, *index as usize) else { continue };
        if column == "_id" {
            continue;
        }
        if new_value.is_null() {
            updated.shift_remove(column);
        } else {
            let next = parse_existing_field_input_value(new_value, updated.get(column));
            updated.insert(column.to_string(), next);
        }
    }
    Value::Object(updated)
}

fn identity_key(document: &Value) -> Option<String> {
    serde_json::to_string(document.as_object()?.get("_id")?).ok()
}

/// `applyMongoGridChangesToDocumentBaseline`: the baseline documents with the dirty rows applied, matched
/// by `_id` (the row index is into `current`).
pub fn apply_grid_changes_to_document_baseline(
    baseline: &[Value],
    current: &[Value],
    dirty_rows: &BTreeMap<usize, BTreeMap<u16, Value>>,
    columns: &[String],
) -> Vec<Value> {
    let mut by_id: BTreeMap<String, &BTreeMap<u16, Value>> = BTreeMap::new();
    for (row, changes) in dirty_rows {
        if let Some(key) = current.get(*row).and_then(identity_key) {
            by_id.insert(key, changes);
        }
    }
    baseline
        .iter()
        .map(|document| match identity_key(document).and_then(|key| by_id.get(&key)) {
            Some(changes) => apply_grid_changes_to_document(document, changes, columns),
            None => document.clone(),
        })
        .collect()
}

/// `buildMongoInsertDocument` (DBX:286-296): `_id` and null cells are skipped.
pub fn build_insert_document(row: &[Value], columns: &[String]) -> Map<String, Value> {
    let mut document = Map::new();
    for (index, _) in columns.iter().enumerate() {
        let Some(column) = column_name(columns, index) else { continue };
        if column == "_id" {
            continue;
        }
        let Some(value) = row.get(index).filter(|value| !value.is_null()) else { continue };
        document.insert(column.to_string(), parse_new_cell(value));
    }
    document
}

/// `buildMongoCopyInsertDocument`: like an insert, but `_id` is kept (a 24-hex text becomes `$oid`) unless
/// primary keys are excluded.
pub fn build_copy_insert_document(row: &[Value], columns: &[String], exclude_primary_keys: bool) -> Map<String, Value> {
    let mut document = Map::new();
    for (index, _) in columns.iter().enumerate() {
        let Some(column) = column_name(columns, index) else { continue };
        if exclude_primary_keys && column == "_id" {
            continue;
        }
        let Some(value) = row.get(index).filter(|value| !value.is_null()) else { continue };
        if column == "_id" {
            if let Some(text) = value.as_str().filter(|text| is_object_id(text)) {
                document.insert(column.to_string(), single_key_object("$oid", Value::String(text.to_string())));
                continue;
            }
        }
        document.insert(column.to_string(), parse_new_cell(value));
    }
    document
}

/// `buildMongoCopyDocumentFromOriginal` (DBX:314-334): untouched fields come from the original BSON, only
/// dirty cells are re-read from the grid text. `None` when `original` is not an object.
pub fn build_copy_document_from_original(
    original: &Value,
    row: &[Value],
    columns: &[String],
    dirty: &[bool],
    exclude_primary_keys: bool,
) -> Option<Map<String, Value>> {
    let source = original.as_object()?;
    let mut document = Map::new();
    for (index, _) in columns.iter().enumerate() {
        let Some(column) = column_name(columns, index) else { continue };
        if exclude_primary_keys && column == "_id" {
            continue;
        }
        // Display strings are ambiguous, so only explicitly edited cells may replace original BSON values.
        if dirty.get(index).copied().unwrap_or(false) {
            if let Some(value) = row.get(index).filter(|value| !value.is_null()) {
                document.insert(column.to_string(), parse_new_cell(value));
            }
            continue;
        }
        if let Some(value) = source.get(column) {
            document.insert(column.to_string(), value.clone());
        }
    }
    Some(document)
}

// ---------------------------------------------------------------------------------------------
// Shell literals and ids
// ---------------------------------------------------------------------------------------------

/// `formatMongoShellLiteral` (DBX:336-359): `ISODate`, `ObjectId`, `NumberLong` and
/// `EJSON.deserialize(...)` for the other wrappers. An integer literal is written verbatim; other numbers
/// as the JS double text.
pub fn format_shell_literal(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number_text(number),
        Value::String(text) => json_string(text),
        Value::Array(items) => format!("[{}]", items.iter().map(format_shell_literal).collect::<Vec<_>>().join(",")),
        Value::Object(map) => {
            if map.len() == 1 {
                match map.iter().next() {
                    Some((key, Value::String(text))) if key == "$date" => {
                        return format!("ISODate({})", json_string(text))
                    }
                    Some((key, Value::String(text))) if key == "$oid" && is_object_id(text) => {
                        return format!("ObjectId({})", json_string(text));
                    }
                    Some((key, Value::String(text))) if key == "$numberLong" => {
                        return format!("NumberLong({})", json_string(text));
                    }
                    _ => {}
                }
            }
            if extended_json_value_type(value).is_some() {
                return format!("EJSON.deserialize({})", serde_json::to_string(map).unwrap_or_default());
            }
            let members: Vec<String> = map
                .iter()
                .map(|(key, member)| format!("{}:{}", json_string(key), format_shell_literal(member)))
                .collect();
            format!("{{{}}}", members.join(","))
        }
    }
}

fn is_extended_id(value: &Value) -> bool {
    let Some(map) = value.as_object() else { return false };
    map.len() == 1
        && (matches!(map.get("$numberLong"), Some(Value::String(_)))
            || matches!(map.get("$oid"), Some(Value::String(_))))
}

/// `serializeMongoDocumentId` (DBX:361-365): a string id is tagged with the sentinel prefix, `$oid` and
/// `$numberLong` are sent as compact extended JSON, anything else as its text.
pub fn serialize_document_id(value: &Value) -> String {
    if let Value::String(text) = value {
        return format!("__dbx_mongo_string_id__{}", json_string(text));
    }
    if is_extended_id(value) {
        return serde_json::to_string(value).unwrap_or_default();
    }
    js_string(value)
}

/// `mongoDocumentIdForGrid` (DBX:367-371): the id as the grid cell holds it.
pub fn document_id_for_grid(value: &Value) -> Value {
    if is_extended_id(value) {
        let map = value.as_object().expect("an extended id is an object");
        let text = map.get("$numberLong").or_else(|| map.get("$oid")).and_then(Value::as_str).unwrap_or_default();
        return Value::String(text.to_string());
    }
    match value {
        Value::Null | Value::String(_) | Value::Number(_) | Value::Bool(_) => value.clone(),
        other => Value::String(serde_json::to_string(other).unwrap_or_default()),
    }
}
