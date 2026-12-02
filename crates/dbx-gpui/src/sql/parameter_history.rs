//! Per-name history of parameter values: a port of `lib/sql/sqlParameterHistory.ts`.
//!
//! Vue keeps `{ version: 1, parameters: { name: [input, ...] } }` as JSON text in the
//! `dbx-sql-parameter-history` localStorage key; here the same JSON lives in the settings store
//! row of that name. The pure functions work on the raw JSON text, so they replay Vue's storage
//! cases byte for byte; [`load`] / [`remember_all`] read and write the settings store.

use gpui_kit::{prelude::*, App};
use serde_json::{json, Map, Value};

use super::parameters::{js_trim, ParamKind, ParamValue};
use crate::settings::SettingsStore;

/// `STORAGE_KEY`.
pub const STORAGE_KEY: &str = "dbx-sql-parameter-history";
/// `MAX_SQL_PARAMETER_HISTORY`.
pub const MAX_HISTORY: usize = 8;

/// `readHistory`: the `parameters` object, or an empty one for anything that is not version 1.
fn read_history(raw: Option<&str>) -> Map<String, Value> {
    let Some(raw) = raw.filter(|raw| !raw.is_empty()) else { return Map::new() };
    let Ok(Value::Object(parsed)) = serde_json::from_str::<Value>(raw) else { return Map::new() };
    if parsed.get("version") != Some(&json!(1)) {
        return Map::new();
    }
    match parsed.get("parameters") {
        Some(Value::Object(parameters)) => parameters.clone(),
        _ => Map::new(),
    }
}

fn write_history(raw: &mut Option<String>, parameters: Map<String, Value>) {
    *raw = Some(json!({ "version": 1, "parameters": parameters }).to_string());
}

/// `normalizeParameterName`.
fn normalize_name(name: &str) -> String {
    js_trim(name).to_lowercase()
}

/// `normalizeInput`.
fn normalize_input(input: &ParamValue) -> Option<ParamValue> {
    if input.kind == ParamKind::Null {
        return Some(ParamValue::new(ParamKind::Null, "NULL"));
    }
    let value = js_trim(&input.value);
    (!value.is_empty()).then(|| ParamValue::new(input.kind, value))
}

fn to_json(input: &ParamValue) -> Value {
    json!({ "kind": input.kind.as_str(), "value": input.value })
}

/// A stored entry as an input (entries Vue could not have written are dropped).
fn from_json(entry: &Value) -> Option<ParamValue> {
    let kind = ParamKind::parse(entry.get("kind")?.as_str()?)?;
    Some(ParamValue::new(kind, entry.get("value")?.as_str()?.to_string()))
}

fn entries(parameters: &Map<String, Value>, key: &str) -> Vec<Value> {
    parameters.get(key).and_then(Value::as_array).cloned().unwrap_or_default()
}

/// `loadSqlParameterHistory(name)` over the raw stored JSON.
pub fn load_from(raw: Option<&str>, name: &str) -> Vec<ParamValue> {
    entries(&read_history(raw), &normalize_name(name)).iter().take(MAX_HISTORY).filter_map(from_json).collect()
}

/// `rememberSqlParameterValue(name, input)`: the new history of `name` (the input first, an equal
/// older entry dropped, at most [`MAX_HISTORY`]). A blank input stores nothing.
pub fn remember_in(raw: &mut Option<String>, name: &str, input: &ParamValue) -> Vec<ParamValue> {
    let Some(normalized) = normalize_input(input) else { return load_from(raw.as_deref(), name) };
    let mut parameters = read_history(raw.as_deref());
    let key = normalize_name(name);
    let previous = entries(&parameters, &key);
    let mut next = vec![to_json(&normalized)];
    next.extend(previous.into_iter().filter(|entry| {
        entry.get("value").and_then(Value::as_str) != Some(normalized.value.as_str())
            || entry.get("kind").and_then(Value::as_str) != Some(normalized.kind.as_str())
    }));
    next.truncate(MAX_HISTORY);
    let result = next.iter().filter_map(from_json).collect();
    parameters.insert(key, Value::Array(next));
    write_history(raw, parameters);
    result
}

/// `rememberSqlParameterValues(values)`, in the order of `values`.
pub fn remember_all_in(raw: &mut Option<String>, values: &[(String, ParamValue)]) -> Vec<(String, Vec<ParamValue>)> {
    values.iter().map(|(name, input)| (name.clone(), remember_in(raw, name, input))).collect()
}

/// The stored JSON text of the settings row (an object written by this port, or a string written
/// by the importer from Vue's localStorage).
fn stored_raw(cx: &App) -> Option<String> {
    match cx.try_global::<SettingsStore>()?.raw(STORAGE_KEY)? {
        Value::String(text) => Some(text.clone()),
        Value::Null => None,
        other => Some(other.to_string()),
    }
}

/// `loadSqlParameterHistory(name)` from the settings store.
pub fn load(name: &str, cx: &App) -> Vec<ParamValue> {
    load_from(stored_raw(cx).as_deref(), name)
}

/// `rememberSqlParameterValues(values)` into the settings store (an in-memory write; the store's
/// writer task persists it off the foreground thread).
pub fn remember_all(values: &[(String, ParamValue)], cx: &mut App) -> Vec<(String, Vec<ParamValue>)> {
    let mut raw = stored_raw(cx);
    let result = remember_all_in(&mut raw, values);
    let Some(text) = raw else { return result };
    let value = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
    if cx.has_global::<SettingsStore>() {
        if let Err(error) = cx.update_global::<SettingsStore, _>(|store, _| store.set_raw(STORAGE_KEY, value)) {
            eprintln!("DBX_GPUI sql parameter history not saved: {error}");
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(kind: ParamKind, value: &str) -> ParamValue {
        ParamValue::new(kind, value)
    }

    #[test]
    fn newest_first_without_duplicates() {
        let mut raw = None;
        remember_in(&mut raw, "start_date", &input(ParamKind::String, "2026-01-01"));
        remember_in(&mut raw, "start_date", &input(ParamKind::String, " 2026-01-02 "));
        let latest = remember_in(&mut raw, "START_DATE", &input(ParamKind::String, "2026-01-01"));
        assert_eq!(latest, [input(ParamKind::String, "2026-01-01"), input(ParamKind::String, "2026-01-02")]);
        assert_eq!(load_from(raw.as_deref(), " Start_Date "), latest);
    }

    #[test]
    fn blank_values_are_not_stored_but_null_is() {
        let mut raw = None;
        assert!(remember_in(&mut raw, "id", &input(ParamKind::Number, "  ")).is_empty());
        assert_eq!(raw, None);
        assert_eq!(remember_in(&mut raw, "id", &input(ParamKind::Null, "")), [input(ParamKind::Null, "NULL")]);
    }

    #[test]
    fn other_versions_read_as_empty() {
        let raw = r#"{"version":2,"parameters":{"a":[{"kind":"string","value":"x"}]}}"#;
        assert!(load_from(Some(raw), "a").is_empty());
        assert!(load_from(Some("{oops"), "a").is_empty());
    }
}
