//! Saved column layouts and frozen-column counts, mirrored from
//! `lib/dataGrid/dataGridColumnLayoutStorage.ts`.
//!
//! The rows are `ui:dbx-data-grid-column-layout:<scope>` and
//! `ui:dbx-data-grid-frozen-columns:<scope>` (`settings/registry.rs`, prefix keys of kind
//! `Json`). They are not preloaded by `SettingsStore::open`: a scope is read on first use
//! with `Storage::load_state` on `services::runtime()`, cached with
//! `SettingsStore::insert_loaded`, and written with `SettingsStore::set_raw`.

use std::collections::HashSet;

use gpui_kit::{App, BorrowAppContext as _, Task};
use serde_json::{json, Value};

use crate::services::{self, Services};
use crate::settings::{SettingsStore, KEY_PREFIX};

/// `STORAGE_PREFIX`
pub const LAYOUT_PREFIX: &str = "dbx-data-grid-column-layout:";
/// `FROZEN_STORAGE_PREFIX`
pub const FROZEN_PREFIX: &str = "dbx-data-grid-frozen-columns:";
/// `TABLE_STORAGE_PREFIX`: the column order of a table, shared by its data tabs and the structure
/// editor's local reorder (`CLS:127-155`).
pub const TABLE_ORDER_PREFIX: &str = "dbx-data-grid-table-column-order:";
/// `STORAGE_VERSION`
const STORAGE_VERSION: u64 = 1;

/// `DataGridColumnLayoutScope`. Empty strings stand for Vue's `undefined` (both read as "").
#[derive(Clone, Copy, Debug)]
pub struct LayoutScope<'a> {
    pub connection_id: &'a str,
    pub database: &'a str,
    pub schema: &'a str,
    pub context: &'a str,
    pub table_schema: &'a str,
    pub table_name: &'a str,
    pub sql: &'a str,
    pub columns: &'a [String],
    pub source_columns: &'a [String],
}

/// JS `\s` and `String.prototype.trim`'s set: WhiteSpace plus LineTerminator.
fn js_space(ch: char) -> bool {
    matches!(
        ch,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
    )
}

/// `normalizeSql`: `.replace(/\s+/g, " ").trim()`.
fn normalize_sql(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len());
    let mut in_space = false;
    for ch in sql.chars() {
        if js_space(ch) {
            in_space = true;
            continue;
        }
        if in_space && !out.is_empty() {
            out.push(' ');
        }
        in_space = false;
        out.push(ch);
    }
    out
}

/// `dataGridColumnLayoutScopeKey` (`:64-68`): fields joined with U+0001, the column and
/// source-column lists joined with NUL; the SQL (whitespace collapsed) only without a table.
pub fn scope_key(s: &LayoutScope) -> String {
    let sql = if s.table_name.is_empty() { normalize_sql(s.sql) } else { String::new() };
    [
        s.connection_id,
        s.database,
        s.schema,
        s.context,
        s.table_schema,
        s.table_name,
        &sql,
        &s.columns.join("\0"),
        &s.source_columns.join("\0"),
    ]
    .join("\u{1}")
}

/// `DataGridColumnLayout`: column order keys (`uniqueDataGridColumnOrderKeys`) in display
/// order, and the keys the user hid. Either list may name columns the current result lacks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoredLayout {
    pub order_keys: Vec<String>,
    pub hidden_keys: Vec<String>,
}

/// `normalizedStringList`: the strings of an array, first occurrence kept.
fn string_list(value: Option<&Value>) -> Vec<String> {
    let mut seen = HashSet::new();
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|key| seen.insert(*key))
        .map(str::to_string)
        .collect()
}

fn unique(keys: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    keys.iter().filter(|key| seen.insert(key.as_str())).cloned().collect()
}

/// `loadDataGridColumnLayout` after `JSON.parse` (`:79-98`): the current shape, or the
/// legacy `{ version, columnSignature?, order }` shape whose signature must match
/// `column_keys.join("\0")`. `None` for anything else.
pub fn parse_layout(raw: &Value, column_keys: &[String]) -> Option<StoredLayout> {
    let object = raw.as_object()?;
    // `parsed.version !== 1`: only the number 1 (1.0 too) passes.
    if object.get("version").and_then(Value::as_f64) != Some(STORAGE_VERSION as f64) {
        return None;
    }
    let order_keys = object.get("orderKeys");
    let hidden_keys = object.get("hiddenKeys");
    if order_keys.is_some_and(Value::is_array) || hidden_keys.is_some_and(Value::is_array) {
        return Some(StoredLayout { order_keys: string_list(order_keys), hidden_keys: string_list(hidden_keys) });
    }
    let order = object.get("order").filter(|order| order.is_array())?;
    // `if (parsed.columnSignature && ...)`: a non-empty string, or any other truthy value
    // (which never equals the joined keys).
    if let Some(signature) = object.get("columnSignature").filter(|s| js_truthy(s)) {
        if signature.as_str() != Some(column_keys.join("\0").as_str()) {
            return None;
        }
    }
    Some(StoredLayout { order_keys: string_list(Some(order)), hidden_keys: Vec::new() })
}

fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `saveDataGridColumnLayout`'s payload (`:100-107`).
pub fn layout_json(l: &StoredLayout) -> Value {
    json!({ "version": STORAGE_VERSION, "orderKeys": unique(&l.order_keys), "hiddenKeys": unique(&l.hidden_keys) })
}

/// `loadDataGridColumnFrozenState(...).frozenCount` (`:168-186`): a bare number, or an object
/// with `frozenCount` (a non-number reads as 0). Vue keeps the number as is and compares
/// `visibleColIdx < frozenCount`, so a fraction freezes as its ceiling and a negative as 0.
pub fn parse_frozen(raw: &Value) -> usize {
    let count = match raw {
        Value::Number(n) => n.as_f64(),
        Value::Object(object) => object.get("frozenCount").map(|count| count.as_f64().unwrap_or(0.0)),
        _ => None,
    };
    match count {
        Some(count) if count.is_finite() && count > 0.0 => count.ceil().min(usize::MAX as f64) as usize,
        _ => 0,
    }
}

/// `saveDataGridColumnFrozenCount` without `orderBeforeFreeze`. Vue removes the row for 0;
/// the settings store cannot delete a row, so 0 is written, which loads as 0.
pub fn frozen_json(count: usize) -> Value {
    json!({ "version": STORAGE_VERSION, "frozenCount": count })
}

/// The cached row, or a read of it on the runtime that is then cached (`Null` when the
/// row does not exist, so it is read once per session).
pub(crate) fn load_row(key: String, cx: &mut App) -> Task<Value> {
    load_row_tagged(key, "data-grid-column-layout", cx)
}

/// What a log line may say about a row key: the diagram keys carry the connection, database and schema names
/// (`dbx:diagram:<kind>:v1:<connectionId>:<database>:<schemaKey>`), so only `dbx:diagram:<kind>` is kept.
pub(crate) fn log_key(key: &str) -> String {
    match key.strip_prefix("dbx:diagram:") {
        Some(rest) => format!("dbx:diagram:{}", rest.split(':').next().unwrap_or("?")),
        None => key.to_string(),
    }
}

/// [`load_row`] whose failure log lines carry `tag` (the feature that owns the row) instead of the grid's.
pub(crate) fn load_row_tagged(key: String, tag: &'static str, cx: &mut App) -> Task<Value> {
    let Some(store) = cx.try_global::<SettingsStore>() else {
        return Task::ready(Value::Null);
    };
    if let Some(value) = store.raw(&key) {
        return Task::ready(value.clone());
    }
    let Some(storage) = cx.try_global::<Services>().map(|services| services.storage.clone()) else {
        return Task::ready(Value::Null);
    };
    let read = services::runtime().map(|rt| {
        let row = format!("{KEY_PREFIX}{key}");
        rt.spawn(async move { storage.load_state(&row).await })
    });
    cx.spawn(async move |cx| {
        let loaded = match read {
            Ok(handle) => handle.await.unwrap_or_else(|error| Err(format!("dbx-core task failed: {error}"))),
            Err(error) => Err(error),
        };
        let value = match loaded {
            Ok(Some((bytes, _))) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                // `JSON.parse` failing is a warning and `null` in Vue.
                eprintln!("DBX_GPUI {tag}:parse {}: {error}", log_key(&key));
                Value::Null
            }),
            Ok(None) => Value::Null,
            Err(error) => {
                eprintln!("DBX_GPUI {tag}:load {}: {error}", log_key(&key));
                return Value::Null;
            }
        };
        cx.update(|cx| {
            if cx.has_global::<SettingsStore>() {
                cx.update_global::<SettingsStore, _>(|store, _| store.insert_loaded(&key, value.clone()));
                cx.global::<SettingsStore>().raw(&key).cloned().unwrap_or(Value::Null)
            } else {
                value
            }
        })
    })
}

fn save_row(key: String, value: Value, cx: &mut App) {
    if !cx.has_global::<SettingsStore>() {
        return;
    }
    if let Err(error) = cx.update_global::<SettingsStore, _>(|store, _| store.set_raw(&key, value)) {
        eprintln!("DBX_GPUI data-grid-column-layout:save {key}: {error}");
    }
}

/// `loadDataGridColumnLayout(scopeKey, columnKeys)`. Vue's signature needs the column keys
/// for the legacy shape, so this takes them too.
pub fn load(scope_key: &str, column_keys: &[String], cx: &mut App) -> Task<Option<StoredLayout>> {
    let row = load_row(format!("{LAYOUT_PREFIX}{scope_key}"), cx);
    let column_keys = column_keys.to_vec();
    cx.spawn(async move |_| parse_layout(&row.await, &column_keys))
}

/// `saveDataGridColumnLayout`
pub fn save(scope_key: &str, l: &StoredLayout, cx: &mut App) {
    save_row(format!("{LAYOUT_PREFIX}{scope_key}"), layout_json(l), cx);
}

/// `loadDataGridColumnFrozenCount`. The caller clamps it to the visible column count
/// (`useDataGridColumnLayout.ts:248-251`).
pub fn load_frozen(scope_key: &str, cx: &mut App) -> Task<usize> {
    let row = load_row(format!("{FROZEN_PREFIX}{scope_key}"), cx);
    cx.spawn(async move |_| parse_frozen(&row.await))
}

/// `saveDataGridColumnFrozenCount` / `removeDataGridColumnFrozenCount`.
pub fn save_frozen(scope_key: &str, count: usize, cx: &mut App) {
    save_row(format!("{FROZEN_PREFIX}{scope_key}"), frozen_json(count), cx);
}

// ---- The table column order (`CLS:127-155`) ------------------------------------------------

/// `tableDataGridColumnOrderScopeKey` (`CLS:127-130`): connection, database, the trimmed schema (or
/// the database without one) and the table, joined with U+0001.
pub fn table_column_order_scope_key(connection_id: &str, database: &str, schema: Option<&str>, table: &str) -> String {
    let namespace =
        schema.map(|schema| schema.trim_matches(js_space)).filter(|schema| !schema.is_empty()).unwrap_or(database);
    [connection_id, database, namespace, table].join("\u{1}")
}

/// `loadTableDataGridColumnOrder` after `JSON.parse` (`CLS:132-142`): `{ version: 1, order }`, the
/// strings of `order` in order; anything else is `[]`.
pub fn parse_table_column_order(raw: &Value) -> Vec<String> {
    let Some(object) = raw.as_object() else { return Vec::new() };
    if object.get("version").and_then(Value::as_f64) != Some(STORAGE_VERSION as f64) {
        return Vec::new();
    }
    match object.get("order").and_then(Value::as_array) {
        Some(order) => order.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        None => Vec::new(),
    }
}

/// `saveTableDataGridColumnOrder`'s payload (`CLS:144-150`).
pub fn table_column_order_json(order: &[String]) -> Value {
    json!({ "version": STORAGE_VERSION, "order": order })
}

/// The stored order when the row is already cached (read before, or written this session); `None`
/// until [`load_table_column_order`] has read it.
pub fn cached_table_column_order(scope_key: &str, cx: &App) -> Option<Vec<String>> {
    let store = cx.try_global::<SettingsStore>()?;
    store.raw(&format!("{TABLE_ORDER_PREFIX}{scope_key}")).map(parse_table_column_order)
}

/// `loadTableDataGridColumnOrder` (`CLS:132`): read once on the runtime, then cached.
pub fn load_table_column_order(scope_key: &str, cx: &mut App) -> Task<Vec<String>> {
    let row = load_row(format!("{TABLE_ORDER_PREFIX}{scope_key}"), cx);
    cx.spawn(async move |_| parse_table_column_order(&row.await))
}

/// `saveTableDataGridColumnOrder` (`CLS:144`).
pub fn save_table_column_order(scope_key: &str, order: &[String], cx: &mut App) {
    save_row(format!("{TABLE_ORDER_PREFIX}{scope_key}"), table_column_order_json(order), cx);
}

/// `removeTableDataGridColumnOrder` (`CLS:152`). The settings store cannot delete a row, so `null`
/// is written, which loads as `[]` (no order).
pub fn remove_table_column_order(scope_key: &str, cx: &mut App) {
    save_row(format!("{TABLE_ORDER_PREFIX}{scope_key}"), Value::Null, cx);
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;

    use super::*;
    use crate::app_paths::AppPaths;

    #[test]
    fn log_key_drops_the_diagram_scope() {
        assert_eq!(log_key("dbx:diagram:layers:v1:c1:payroll_prod:hr,finance"), "dbx:diagram:layers");
        assert_eq!(log_key("dbx:diagram:positions"), "dbx:diagram:positions");
        assert_eq!(log_key("dbx:data-grid:abc"), "dbx:data-grid:abc", "other rows keep their key");
    }

    fn keys(list: &[&str]) -> Vec<String> {
        list.iter().map(|key| key.to_string()).collect()
    }

    #[test]
    fn scope_key_joins_like_vue() {
        let columns = keys(&["a", "b"]);
        let sources = keys(&["x", ""]);
        let scope = LayoutScope {
            connection_id: "c1",
            database: "db",
            schema: "",
            context: "query",
            table_schema: "",
            table_name: "",
            sql: "  select *\n\tfrom  t \u{3000}",
            columns: &columns,
            source_columns: &sources,
        };
        assert_eq!(scope_key(&scope), "c1\u{1}db\u{1}\u{1}query\u{1}\u{1}\u{1}select * from t\u{1}a\0b\u{1}x\0");
        let table = LayoutScope { table_name: "t", ..scope };
        assert_eq!(scope_key(&table), "c1\u{1}db\u{1}\u{1}query\u{1}\u{1}t\u{1}\u{1}a\0b\u{1}x\0");
        // U+0085 is not JS whitespace.
        assert_eq!(normalize_sql("a\u{85}b"), "a\u{85}b");
    }

    #[test]
    fn parse_layout_reads_current_and_legacy_shapes() {
        let cols = keys(&["a\u{0}0", "b\u{0}0"]);
        let current = json!({ "version": 1, "orderKeys": ["b\u{0}0", "a\u{0}0", "b\u{0}0", 3], "hiddenKeys": "x" });
        assert_eq!(
            parse_layout(&current, &cols),
            Some(StoredLayout { order_keys: keys(&["b\u{0}0", "a\u{0}0"]), hidden_keys: vec![] })
        );
        let legacy = json!({ "version": 1, "columnSignature": "a\u{0}0\u{0}b\u{0}0", "order": ["b\u{0}0"] });
        assert_eq!(parse_layout(&legacy, &cols).unwrap().order_keys, keys(&["b\u{0}0"]));
        let wrong = json!({ "version": 1, "columnSignature": "zzz", "order": ["b\u{0}0"] });
        assert_eq!(parse_layout(&wrong, &cols), None);
        assert_eq!(parse_layout(&json!({ "version": 2, "orderKeys": [] }), &cols), None);
        assert_eq!(parse_layout(&json!({ "version": 1 }), &cols), None);
        assert_eq!(parse_layout(&json!("x"), &cols), None);
    }

    #[test]
    fn frozen_state_parses_like_vue() {
        assert_eq!(parse_frozen(&json!(2)), 2);
        assert_eq!(parse_frozen(&json!({ "version": 1, "frozenCount": 3, "orderBeforeFreeze": ["a"] })), 3);
        assert_eq!(parse_frozen(&json!({ "frozenCount": "3" })), 0);
        assert_eq!(parse_frozen(&json!({ "count": 3 })), 0);
        assert_eq!(parse_frozen(&json!(-1)), 0);
        assert_eq!(parse_frozen(&Value::Null), 0);
        assert_eq!(parse_frozen(&frozen_json(4)), 4);
    }

    #[gpui_kit::test]
    fn layout_store_lazy_loads_and_saves(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let services = services::open(AppPaths::at(dir.path().join("data"))).expect("services");
        let storage = services.storage.clone();
        let rt = services::runtime().unwrap();
        let cols = keys(&["a\u{0}0", "b\u{0}0"]);
        let stored = json!({ "version": 1, "orderKeys": ["b\u{0}0"], "hiddenKeys": ["a\u{0}0"] });
        rt.block_on(storage.save_state(
            &format!("{KEY_PREFIX}{LAYOUT_PREFIX}s1"),
            stored.to_string().as_bytes(),
            "application/json",
        ))
        .unwrap();
        rt.block_on(storage.save_state(&format!("{KEY_PREFIX}{FROZEN_PREFIX}s1"), b"2", "application/json")).unwrap();
        // Opened after the rows exist: prefix rows are not preloaded.
        let settings = SettingsStore::open(storage.clone(), rt).expect("settings");
        assert!(settings.raw(&format!("{LAYOUT_PREFIX}s1")).is_none());
        cx.update(|cx| {
            cx.set_global(services);
            cx.set_global(settings);
        });

        let layout = cx.update(|cx| load("s1", &cols, cx));
        let layout = cx.foreground_executor().block_test(layout);
        assert_eq!(layout, Some(StoredLayout { order_keys: keys(&["b\u{0}0"]), hidden_keys: keys(&["a\u{0}0"]) }));
        let frozen = cx.update(|cx| load_frozen("s1", cx));
        assert_eq!(cx.foreground_executor().block_test(frozen), 2);
        let missing = cx.update(|cx| load("nope", &cols, cx));
        assert_eq!(cx.foreground_executor().block_test(missing), None);

        let next = StoredLayout { order_keys: keys(&["a\u{0}0", "b\u{0}0"]), hidden_keys: vec![] };
        cx.update(|cx| {
            save("s1", &next, cx);
            save_frozen("s1", 1, cx);
            cx.global::<SettingsStore>().flush().unwrap();
        });
        // Cached: the next load does not read the database.
        let cached = cx.update(|cx| load("s1", &cols, cx));
        assert_eq!(cx.foreground_executor().block_test(cached), Some(next.clone()));

        // A re-opened store reads the saved rows.
        let reopened = SettingsStore::open(storage, rt).expect("settings");
        cx.update(|cx| cx.set_global(reopened));
        let layout = cx.update(|cx| load("s1", &cols, cx));
        assert_eq!(cx.foreground_executor().block_test(layout), Some(next));
        let frozen = cx.update(|cx| load_frozen("s1", cx));
        assert_eq!(cx.foreground_executor().block_test(frozen), 1);
    }
}
