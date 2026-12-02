//! Task 3: replays the condition history, `combineWhereInputs` / `normalizeWhereInput` and the
//! database-sort SQL recorded by `scripts/gpui/edit-parity.mjs` (`conditionHistory`,
//! `combineWhere`, `normalizeWhere`, `sortedQuerySql`).

use dbx_core::models::connection::DatabaseType;
use dbx_gpui::grid::SortDir;
use dbx_gpui::query::query_surface::{build_sorted_sql, sorted_query_options};
use dbx_gpui::table_data::conditions::{
    combine_where_inputs, database_sort_order_by, history_key, normalize_where_input, ConditionHistory, ConditionKind,
    ConditionScope, MAX_HISTORY_PER_SCOPE, STORAGE_KEY,
};
use serde_json::Value;

use super::{cases, fixture};

fn kind(case: &Value) -> ConditionKind {
    match case["kind"].as_str() {
        Some("where") => ConditionKind::Where,
        Some("orderBy") => ConditionKind::OrderBy,
        other => panic!("unknown kind {other:?}"),
    }
}

fn field<'a>(scope: &'a Value, name: &str) -> &'a str {
    scope[name].as_str().unwrap_or("")
}

fn scope_of(scope: &Value) -> ConditionScope<'_> {
    ConditionScope {
        connection_id: field(scope, "connectionId"),
        database: field(scope, "database"),
        schema: field(scope, "schema"),
        table: field(scope, "tableName"),
    }
}

/// The stored text as Vue wrote it, parsed (key order does not matter).
fn stored(history: &ConditionHistory) -> Value {
    history.to_value()
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().expect("array").iter().map(|v| v.as_str().expect("string").to_owned()).collect()
}

#[test]
fn condition_history_matches_vue() {
    let history = &fixture()["conditionHistory"];
    assert_eq!(history["storageKey"], STORAGE_KEY);
    assert_eq!(history["maxEntries"], MAX_HISTORY_PER_SCOPE);

    let keys = history["keys"].as_array().expect("keys");
    assert!(keys.len() >= 8);
    for case in keys {
        assert_eq!(history_key(kind(case), &scope_of(&case["scope"])), case["key"].as_str().unwrap(), "{case}");
    }

    // The ops are one session: each acts on what the previous ones stored. A `load` that carries
    // its own `stored` text (corrupt JSON, another version) reads that instead.
    let mut state = ConditionHistory::default();
    let ops = history["ops"].as_array().expect("ops");
    assert!(ops.len() >= 39);
    for (index, op) in ops.iter().enumerate() {
        let (kind, scope) = (kind(op), scope_of(&op["scope"]));
        let value = op["value"].as_str().unwrap_or("");
        let want = strings(&op["result"]);
        let got = match op["op"].as_str().unwrap() {
            "remember" => state.remember(kind, &scope, value).0,
            "forget" => state.forget(kind, &scope, value).0,
            "load" => {
                let raw = op["stored"].as_str().expect("stored text");
                let read = ConditionHistory::from_raw(Some(raw));
                // The raw text of a healthy session is the state the earlier ops built.
                if serde_json::from_str::<Value>(raw).is_ok_and(|v| v["version"] == 1) {
                    assert_eq!(stored(&state), serde_json::from_str::<Value>(raw).unwrap(), "op {index}: state");
                }
                read.load(kind, &scope, value)
            }
            other => panic!("unknown op {other}"),
        };
        assert_eq!(got, want, "op {index} {op}");
        if matches!(op["op"].as_str(), Some("remember" | "forget")) {
            let raw: Value = serde_json::from_str(op["stored"].as_str().unwrap()).unwrap();
            assert_eq!(stored(&state), raw, "op {index}: stored");
        }
    }
}

#[test]
fn combine_where_matches_vue() {
    let combine = cases("combineWhere");
    assert!(combine.len() >= 40);
    for case in combine {
        let manual = case["manual"].as_str().unwrap_or("");
        let structured = case["structured"].as_str().unwrap_or("");
        assert_eq!(combine_where_inputs(manual, structured).as_deref(), case["combined"].as_str(), "{case}");
    }
    let normalize = cases("normalizeWhere");
    assert!(normalize.len() >= 10);
    for case in normalize {
        assert_eq!(
            normalize_where_input(case["input"].as_str().unwrap_or("")),
            case["normalized"].as_str().unwrap(),
            "{case}"
        );
    }
}

fn direction(case: &Value) -> Option<SortDir> {
    case["direction"].as_str().map(|d| if d == "asc" { SortDir::Asc } else { SortDir::Desc })
}

fn connection_type(case: &Value) -> Option<DatabaseType> {
    serde_json::from_value(case["connection"]["db_type"].clone()).ok()
}

#[test]
fn sorted_query_sql_matches_core() {
    let sorted = cases("sortedQuerySql");
    assert!(sorted.len() >= 10);
    let (mut data, mut query) = (0, 0);
    for case in sorted {
        let name = case["name"].as_str().unwrap();
        let db = connection_type(case);
        match case["mode"].as_str().unwrap() {
            "data" => {
                data += 1;
                let quote = case["connection"]["identifierQuote"].as_str();
                let got = database_sort_order_by(db, case["column"].as_str().unwrap(), direction(case), quote);
                assert_eq!(got.as_deref(), case["orderByInput"].as_str(), "{name}: the ORDER BY input");
                assert_eq!(
                    got.as_deref(),
                    case["tableSelectOptions"]["orderBy"].as_str(),
                    "{name}: the clause the SQL is built with"
                );
            }
            "query" => {
                query += 1;
                let sql = case["sql"].as_str().unwrap();
                let Some(dir) = direction(case) else {
                    // Clear Sort re-runs the base SQL as it is.
                    assert!(case["sortedOptions"].is_null(), "{name}");
                    assert_eq!(case["executedSql"][0], sql, "{name}");
                    continue;
                };
                let columns = strings(&case["resultColumns"]);
                let column = case["column"].as_str().unwrap().to_owned();
                let index = case["columnIndex"].as_u64().unwrap() as usize;
                let options = sorted_query_options(sql, db, columns.clone(), index, column.clone(), dir);
                assert_eq!(serde_json::to_value(&options).unwrap(), case["sortedOptions"], "{name}: options");
                let built = build_sorted_sql(sql, db, columns, index, column, dir)
                    .unwrap_or_else(|| panic!("{name}: core refused"));
                assert!(built.contains(&case["column"].as_str().unwrap().replace('"', "")), "{name}: {built}");
            }
            other => panic!("unknown mode {other}"),
        }
    }
    assert!(data >= 6 && query >= 4, "both modes are covered");
}
