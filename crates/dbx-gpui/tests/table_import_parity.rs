//! Replays `tests/fixtures/table-import-parity.json` (recorded by `scripts/gpui/table-import-parity.mjs`
//! from `lib/table/tableImport.ts`) against `dbx_gpui::table_import::model` (plan P3.9 Task 1).

use dbx_app::table_import::{TableImportPhase, TableImportStatus};
use dbx_gpui::table_import::model::{
    import_data_type_for_database, import_progress_percent, suggest_import_target_data_types, ImportProgressView,
    InferredType,
};
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/table-import-parity.json");

fn cases(name: &str) -> Vec<Value> {
    let fixture: Value = serde_json::from_str(FIXTURE).expect("fixture is JSON");
    fixture[name].as_array().unwrap_or_else(|| panic!("fixture lacks {name}")).clone()
}

fn inferred(name: &str) -> InferredType {
    match name {
        "boolean" => InferredType::Boolean,
        "integer" => InferredType::Integer,
        "decimal" => InferredType::Decimal,
        "date" => InferredType::Date,
        "timestamp" => InferredType::Timestamp,
        "json" => InferredType::Json,
        "text" => InferredType::Text,
        other => panic!("unknown inferred type {other}"),
    }
}

#[test]
fn import_data_type_matrix_matches_vue() {
    let cases = cases("importDataTypeForDatabase");
    assert!(cases.len() >= 7 * 2, "fixture has {} cases", cases.len());
    for case in &cases {
        let t = case["type"].as_str().expect("type");
        let db = case["db"].as_str();
        let expected = case["result"].as_str().expect("result");
        assert_eq!(import_data_type_for_database(inferred(t), db), expected, "{t} for {db:?}");
    }
}

#[test]
fn suggested_types_match_vue() {
    let cases = cases("suggestImportTargetDataTypes");
    assert_eq!(cases.len(), 30);
    for case in &cases {
        let name = case["name"].as_str().unwrap_or_default();
        let db = case["db"].as_str();
        let columns: Vec<String> = case["columns"]
            .as_array()
            .expect("columns")
            .iter()
            .map(|c| c.as_str().unwrap_or_default().to_string())
            .collect();
        let rows: Vec<Vec<Value>> =
            case["rows"].as_array().expect("rows").iter().map(|r| r.as_array().expect("row").clone()).collect();
        let result = suggest_import_target_data_types(&columns, &rows, db);
        assert_eq!(result.len(), columns.len(), "{name} / {db:?}");
        for (column, data_type) in &result {
            let expected =
                case["result"][column.as_str()].as_str().unwrap_or_else(|| panic!("{name}: no result for {column}"));
            assert_eq!(data_type, expected, "{name} / {db:?} / {column}");
        }
    }
}

fn status(name: &str) -> TableImportStatus {
    match name {
        "running" => TableImportStatus::Running,
        "done" => TableImportStatus::Done,
        "error" => TableImportStatus::Error,
        "cancelled" => TableImportStatus::Cancelled,
        other => panic!("unknown status {other}"),
    }
}

fn phase(name: &str) -> TableImportPhase {
    match name {
        "preparing" => TableImportPhase::Preparing,
        "detectingEncoding" => TableImportPhase::DetectingEncoding,
        "reading" => TableImportPhase::Reading,
        "writing" => TableImportPhase::Writing,
        "finalizing" => TableImportPhase::Finalizing,
        "done" => TableImportPhase::Done,
        other => panic!("unknown phase {other}"),
    }
}

#[test]
fn progress_percent_matrix_matches_vue() {
    let cases = cases("tableImportProgressPercent");
    assert_eq!(cases.len(), 40);
    for case in &cases {
        let p = &case["progress"];
        let view = ImportProgressView {
            status: p["status"].as_str().map(status),
            phase: p["phase"].as_str().map(phase),
            rows_imported: p["rowsImported"].as_u64().unwrap_or(0) as usize,
            total_rows: p["totalRows"].as_u64().unwrap_or(0) as usize,
            total_rows_exact: p["totalRowsExact"].as_bool(),
            bytes_read: p["bytesRead"].as_u64(),
            total_bytes: p["totalBytes"].as_u64(),
            elapsed_ms: None,
            error: None,
        };
        let expected = case["percent"].as_u64().expect("percent") as u8;
        assert_eq!(import_progress_percent(Some(&view)), expected, "{p}");
    }
}
