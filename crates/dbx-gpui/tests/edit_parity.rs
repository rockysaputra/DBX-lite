//! Replays the Vue table-data editing behaviour recorded by `scripts/gpui/edit-parity.mjs`
//! (`tests/fixtures/edit-parity.json`). Task 1: capabilities, editability helpers, the metadata
//! scope and query-result metadata. Later P2.6 tasks append their sections below.

use std::sync::Arc;

use dbx_core::db::{ColumnInfo, IndexInfo};
use dbx_core::models::connection::DatabaseType;
use dbx_core::sql_editability::{EditableQuerySource, QueryEditability, QueryEditabilityReason};
use dbx_gpui::table_data::capabilities::{
    can_delete_existing_tdengine_rows, can_edit_existing_rows, can_insert_rows, can_use_keyless_row_predicate,
    editable_primary_keys, editable_row_identifier_columns, has_complete_tdengine_row_identity,
    is_clickhouse_existing_row_readonly_column, is_existing_row_readonly_column, is_hidden_grid_column,
    is_table_data_editable, is_tdengine_existing_row_readonly_column, should_include_synthetic_row_id,
    supports_grid_transaction, synthetic_key, table_data_capability, uses_keyless_row_predicate,
    uses_synthetic_row_id_key,
};
use dbx_gpui::table_data::meta::{to_data_tab_meta, TABLE_METADATA_CACHE_TTL_MS};
use dbx_gpui::table_data::{query_meta_patch, TableMeta, TableMetaRequest};
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/edit-parity.json");

fn fixture() -> &'static Value {
    static FIXTURE_VALUE: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    FIXTURE_VALUE.get_or_init(|| serde_json::from_str(FIXTURE).expect("fixture is JSON"))
}

fn cases(key: &str) -> &'static Vec<Value> {
    fixture()[key].as_array().unwrap_or_else(|| panic!("{key} is an array"))
}

fn db_type(case: &Value) -> Option<DatabaseType> {
    match &case["dbType"] {
        Value::Null => None,
        db => Some(serde_json::from_value(db.clone()).unwrap_or_else(|_| panic!("unknown dbType {db}"))),
    }
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().expect("string array").iter().map(|v| v.as_str().expect("string").to_owned()).collect()
}

fn opt_str(value: &Value) -> Option<&str> {
    value.as_str()
}

fn column_set(name: &str) -> (Vec<ColumnInfo>, Vec<IndexInfo>) {
    let set = &fixture()["columnSets"][name];
    (
        serde_json::from_value(set["columns"].clone()).expect("columns"),
        serde_json::from_value(set["indexes"].clone()).expect("indexes"),
    )
}

// ---------------------------------------------------------------------------------------------
// Task 1: capabilities and editability helpers
// ---------------------------------------------------------------------------------------------

#[test]
fn capability_table_matches_vue() {
    let cases = cases("capability");
    assert!(cases.len() >= 80, "every DatabaseType plus null");
    for case in cases {
        let db = db_type(case);
        let cap = table_data_capability(db);
        let want = &case["tableData"];
        let got = serde_json::json!({
            "insert": cap.insert,
            "updateRequiresPrimaryKey": cap.update_requires_primary_key,
            "deleteRequiresPrimaryKey": cap.delete_requires_primary_key,
            "keylessRowPredicate": cap.keyless_row_predicate,
            "requiresTransactionalTableForExistingRows": cap.requires_transactional_table_for_existing_rows,
            "existingRowsReadonly": cap.existing_rows_readonly,
            "transaction": cap.transaction,
            "readonly": cap.readonly,
        });
        assert_eq!(&got, want, "tableData of {:?}", case["dbType"]);
        assert_eq!(
            synthetic_key(db).map(|key| key.as_str()),
            opt_str(&case["syntheticKey"]),
            "syntheticKey of {:?}",
            case["dbType"]
        );
    }
}

#[test]
fn editability_helpers_match_vue() {
    let mut total = 0;
    for case in cases("editablePrimaryKeys") {
        let (columns, _) = column_set(case["columnSet"].as_str().unwrap());
        let got = editable_primary_keys(db_type(case), &columns, opt_str(&case["tableType"]));
        assert_eq!(got, strings(&case["keys"]), "editablePrimaryKeys {case}");
        total += 1;
    }
    for case in cases("rowIdentifier") {
        let (columns, indexes) = column_set(case["columnSet"].as_str().unwrap());
        let indexes = if case["indexesOmitted"] == true { Vec::new() } else { indexes };
        let got = editable_row_identifier_columns(db_type(case), &columns, &indexes, opt_str(&case["tableType"]));
        assert_eq!(got, strings(&case["columns"]), "rowIdentifier {case}");
        total += 1;
    }
    for case in cases("isEditable") {
        let db = db_type(case);
        let keys = strings(&case["primaryKeys"]);
        let table_type = opt_str(&case["tableType"]);
        assert_eq!(is_table_data_editable(db, &keys, table_type), case["editable"] == true, "isEditable {case}");
        assert_eq!(can_insert_rows(db), case["canInsert"] == true, "canInsert {case}");
        assert_eq!(supports_grid_transaction(db), case["transaction"] == true, "transaction {case}");
        assert_eq!(uses_keyless_row_predicate(db), case["keylessRowPredicate"] == true, "keyless {case}");
        assert_eq!(can_use_keyless_row_predicate(db, &keys), case["canUseKeylessRowPredicate"] == true, "{case}");
        assert_eq!(
            can_delete_existing_tdengine_rows(db, &keys),
            case["canDeleteExistingTdengineRows"] == true,
            "{case}"
        );
        total += 1;
    }
    for case in cases("canEditExisting") {
        let keys = case["primaryKeys"].as_array().map(|_| strings(&case["primaryKeys"]));
        let got = can_edit_existing_rows(db_type(case), case["hiveTransactional"].as_bool(), keys.as_deref());
        assert_eq!(got, case["editable"] == true, "canEditExisting {case}");
        total += 1;
    }
    for case in cases("syntheticRowId") {
        let db = db_type(case);
        let keys = strings(&case["primaryKeys"]);
        let table_type = opt_str(&case["tableType"]);
        assert_eq!(should_include_synthetic_row_id(db, &keys, table_type), case["include"] == true, "include {case}");
        assert_eq!(uses_synthetic_row_id_key(db, &keys, table_type), case["usesKey"] == true, "usesKey {case}");
        total += 1;
    }
    for case in cases("hiddenColumn") {
        let got = is_hidden_grid_column(
            db_type(case),
            case["column"].as_str().unwrap(),
            &strings(&case["primaryKeys"]),
            opt_str(&case["tableType"]),
        );
        assert_eq!(got, case["hidden"] == true, "hiddenColumn {case}");
        total += 1;
    }
    // `rcColumns` of the generator (`edit-parity.mjs` capabilityFixture).
    let rc_columns: Vec<ColumnInfo> = serde_json::from_value(serde_json::json!([
        {"name": "ts", "data_type": "timestamp", "is_nullable": false, "column_default": null, "is_primary_key": true, "extra": null, "comment": null},
        {"name": "location", "data_type": "binary", "is_nullable": true, "column_default": null, "is_primary_key": false, "extra": "TAG", "comment": null},
        {"name": "region", "data_type": "String", "is_nullable": true, "column_default": null, "is_primary_key": false, "extra": "partition_key", "comment": null},
        {"name": "value", "data_type": "double", "is_nullable": true, "column_default": null, "is_primary_key": false, "extra": null, "comment": null}
    ]))
    .unwrap();
    for case in cases("readonlyColumn") {
        let db = db_type(case);
        let column = case["column"].as_str().unwrap();
        let keys = strings(&case["primaryKeys"]);
        let columns: &[ColumnInfo] = if case["columnsOmitted"] == true { &[] } else { &rc_columns };
        assert_eq!(is_tdengine_existing_row_readonly_column(db, column, columns), case["tdengine"] == true, "{case}");
        assert_eq!(
            is_clickhouse_existing_row_readonly_column(db, column, &keys, columns),
            case["clickhouse"] == true,
            "{case}"
        );
        assert_eq!(is_existing_row_readonly_column(db, column, &keys, columns), case["readonly"] == true, "{case}");
        total += 1;
    }
    for case in cases("tdengineRowIdentity") {
        let result: Vec<Option<String>> =
            case["resultColumns"].as_array().unwrap().iter().map(|v| v.as_str().map(str::to_owned)).collect();
        let got = has_complete_tdengine_row_identity(db_type(case), &strings(&case["primaryKeys"]), &result);
        assert_eq!(got, case["complete"] == true, "tdengineRowIdentity {case}");
        total += 1;
    }
    assert!(total >= 80, "at least 80 helper cases, got {total}");
}

// ---------------------------------------------------------------------------------------------
// Task 1: metadata scope
// ---------------------------------------------------------------------------------------------

#[test]
fn meta_scope_matches_vue() {
    let scope = &fixture()["metaScope"];
    assert_eq!(scope["ttlMs"].as_u64(), Some(TABLE_METADATA_CACHE_TTL_MS));
    for case in scope["cases"].as_array().unwrap() {
        let request = &case["request"];
        let db = match &request["databaseType"] {
            Value::Null => None,
            db => Some(serde_json::from_value(db.clone()).unwrap()),
        };
        let req = TableMetaRequest {
            connection_id: request["connectionId"].as_str().unwrap().into(),
            database: request["database"].as_str().unwrap().into(),
            schema: request["schema"].as_str().unwrap_or("").into(),
            table_name: request["tableName"].as_str().unwrap().into(),
            table_type: request["tableType"].as_str().map(Into::into),
            db_type: db,
            driver_profile: request["driverProfile"].as_str().map(Into::into),
            catalog: request["catalog"].as_str().map(Into::into),
        };
        assert_eq!(req.scope_key(), case["key"].as_str().unwrap(), "scope key of {request}");
    }
    for case in scope["toDataTabMeta"].as_array().unwrap() {
        let want = &case["meta"];
        let base = TableMeta {
            catalog: None,
            database: "app".into(),
            schema: Some("public".into()),
            table_name: "users".into(),
            table_type: "TABLE".into(),
            columns: serde_json::from_value(want["columns"].clone()).unwrap(),
            indexes: Vec::new(),
            primary_keys: vec!["id".into()],
        };
        let overrides = match &case["overrides"] {
            Value::Null => None,
            value => Some(value["schema"].as_str().map(str::to_owned)),
        };
        let got = to_data_tab_meta(&base, overrides);
        assert_eq!(got.schema.as_deref(), want["schema"].as_str(), "{case}");
        assert_eq!(got.table_name, want["tableName"].as_str().unwrap());
        assert_eq!(got.primary_keys, strings(&want["primaryKeys"]));
    }
}

// ---------------------------------------------------------------------------------------------
// Task 1: query-result metadata (single-source branch, Ruling R2)
// ---------------------------------------------------------------------------------------------

fn reason_str(reason: Option<QueryEditabilityReason>) -> Value {
    reason.map(|reason| serde_json::to_value(reason).unwrap()).unwrap_or(Value::Null)
}

/// The loaded metadata the caller would pass: `tables[name]` with the database and write schema
/// the connection-side target resolution produced (recorded in the expected patch).
fn table_meta_for(case: &Value, source: &EditableQuerySource) -> Option<Arc<TableMeta>> {
    let db = db_type(case);
    let columns: Vec<ColumnInfo> = match case["tables"].get(&source.table_name)? {
        Value::Null => return None,
        value => serde_json::from_value(value.clone()).unwrap(),
    };
    let expected = &case["patch"]["tableMeta"];
    let display = case["patch"]["displaySourceColumns"]
        .as_array()
        .and_then(|refs| refs.iter().find(|r| r["tableName"].as_str() == Some(source.table_name.as_str())).cloned());
    let schema = match (expected["tableName"].as_str() == Some(source.table_name.as_str()), &display) {
        (true, _) => expected["schema"].as_str().map(str::to_owned),
        (false, Some(display)) => display["schema"].as_str().map(str::to_owned),
        (false, None) => None,
    };
    let primary_keys = editable_row_identifier_columns(db, &columns, &[], None);
    Some(Arc::new(TableMeta {
        catalog: None,
        database: case["database"].as_str().unwrap_or("").into(),
        schema,
        table_name: source.table_name.clone(),
        table_type: String::new(),
        columns,
        indexes: Vec::new(),
        primary_keys,
    }))
}

#[test]
fn query_meta_matches_vue_single_source() {
    let cases = cases("queryMeta");
    assert!(cases.len() >= 25);
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let editability: QueryEditability = serde_json::from_value(case["editability"].clone()).expect("editability");
        // The fixture's analysis is dbx-core's own output for the SQL.
        let core = dbx_core::sql_editability::analyze_editable_query_editability(case["sql"].as_str().unwrap());
        assert_eq!(core, editability, "{name}: core analysis");
        let result_columns = strings(&case["resultColumns"]);
        let db = db_type(case);
        let patch = query_meta_patch(&editability, &result_columns, &|source| table_meta_for(case, source), db);
        let want = &case["patch"];

        if want["multiSource"] == true {
            // R2: joined results stay read-only (gap row, owner P4); comments are kept.
            assert_eq!(patch.editability_reason, Some(QueryEditabilityReason::ComplexSource), "{name}");
            assert!(patch.table_meta.is_none(), "{name}");
            let comments: Vec<Option<String>> = serde_json::from_value(want["columnComments"].clone()).unwrap();
            assert_eq!(patch.column_comments, Some(comments), "{name}: comments");
            continue;
        }

        assert_eq!(reason_str(patch.editability_reason), want["editabilityReason"], "{name}: reason");
        assert_eq!(patch.editable(), want["editable"] == true, "{name}: editable");
        if patch.editability_reason == Some(QueryEditabilityReason::Aggregation) {
            // R2: `resolveAggregationQueryMetadata` (grouped-result comments, MySQL GROUP BY
            // writeback) is not ported; only core's reason is kept (gap row, owner P4).
            continue;
        }
        let source_columns: Option<Vec<Option<String>>> =
            serde_json::from_value(want["sourceColumns"].clone()).unwrap();
        assert_eq!(patch.source_columns, source_columns, "{name}: sourceColumns");
        let comments: Option<Vec<Option<String>>> = serde_json::from_value(want["columnComments"].clone()).unwrap();
        assert_eq!(patch.column_comments, comments, "{name}: columnComments");
        let allow_insert = patch.analysis.as_ref().and_then(|analysis| analysis.allow_insert);
        assert_eq!(allow_insert, want["allowInsert"].as_bool(), "{name}: allowInsert");

        match (&patch.table_meta, &want["tableMeta"]) {
            (None, Value::Null) => {}
            (Some(meta), expected) if !expected.is_null() => {
                assert_eq!(meta.table_name, expected["tableName"].as_str().unwrap(), "{name}: tableName");
                assert_eq!(meta.primary_keys, strings(&expected["primaryKeys"]), "{name}: primaryKeys");
                let columns: Vec<String> = meta.columns.iter().map(|c| c.name.clone()).collect();
                assert_eq!(columns, strings(&expected["columns"]), "{name}: columns");
            }
            (got, expected) => panic!("{name}: tableMeta {got:?} != {expected}"),
        }

        let display: Option<Vec<Value>> = patch.display_source_columns.as_ref().map(|refs| {
            refs.iter()
                .map(|r| match r {
                    None => Value::Null,
                    Some(r) => serde_json::json!({
                        "database": r.database, "schema": r.schema, "sourceColumn": r.source_column,
                        "sourceKey": r.source_key, "tableName": r.table_name,
                    }),
                })
                .collect()
        });
        let want_display: Option<Vec<Value>> = serde_json::from_value(want["displaySourceColumns"].clone()).unwrap();
        assert_eq!(display, want_display, "{name}: displaySourceColumns");
    }
}

// Task 4: the pending-change model, coercion, placement, paste, save options and temporal rules
// (tests/edit_parity/pending.rs).
#[path = "edit_parity/pending.rs"]
mod pending;

// Task 3: the condition history, combineWhereInputs and the database-sort SQL
// (tests/edit_parity/conditions.rs).
#[path = "edit_parity/conditions.rs"]
mod conditions;

// Task 2: the data-tab open policy and the table SELECT options (tests/edit_parity/open_data.rs).
#[path = "edit_parity/open_data.rs"]
mod open_data;

// Task 9: the Export menu, plan and file names (tests/edit_parity/export.rs).
#[path = "edit_parity/export.rs"]
mod export;

// Task 8: the filter modes, structured WHERE, column value filters, filter memory and the cell
// Filter submenu (tests/edit_parity/filters.rs).
#[path = "edit_parity/filters.rs"]
mod filters;
