//! Replays `tests/fixtures/transfer-parity.json` (recorded by `scripts/gpui/transfer-parity.mjs` from
//! `transferObjectKinds.ts`, `transferStrategy.ts` and `jdbcDialect.ts`) against `dbx_gpui::data_transfer::model`
//! (plan P3.9 Task 5).

use dbx_core::models::connection::ConnectionConfig;
use dbx_core::transfer::{TransferContent, TransferObjectKind};
use dbx_gpui::data_transfer::library::kind_name;
use dbx_gpui::data_transfer::model::{
    cross_family_transferable_kinds, rebuild_unavailable_reason, transfer_database_type,
    transfer_object_kinds_for_database, RebuildUnavailable,
};
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/transfer-parity.json");

fn cases(name: &str) -> Vec<Value> {
    let fixture: Value = serde_json::from_str(FIXTURE).expect("fixture is JSON");
    fixture[name].as_array().unwrap_or_else(|| panic!("fixture lacks {name}")).clone()
}

fn names(kinds: Vec<TransferObjectKind>) -> Vec<String> {
    kinds.into_iter().map(|kind| kind_name(kind).to_string()).collect()
}

fn expected(case: &Value) -> Vec<String> {
    case["result"].as_array().expect("result").iter().map(|v| v.as_str().expect("kind").to_string()).collect()
}

#[test]
fn object_kinds_per_database_match_vue() {
    let cases = cases("transferObjectKindsForDatabase");
    assert!(cases.len() > 50, "fixture has {} cases", cases.len());
    for case in &cases {
        let db = case["db"].as_str();
        assert_eq!(names(transfer_object_kinds_for_database(db)), expected(case), "{db:?}");
    }
}

#[test]
fn cross_family_kinds_match_vue() {
    let cases = cases("crossFamilyTransferableKinds");
    assert!(cases.len() > 100, "fixture has {} cases", cases.len());
    for case in &cases {
        let (a, b) = (case["a"].as_str(), case["b"].as_str());
        assert_eq!(names(cross_family_transferable_kinds(a, b)), expected(case), "{a:?} -> {b:?}");
    }
}

#[test]
fn rebuild_availability_matches_vue() {
    let cases = cases("rebuildUnavailableReason");
    assert!(cases.len() > 100, "fixture has {} cases", cases.len());
    for case in &cases {
        let content = match case["content"].as_str().expect("content") {
            "structureAndData" => TransferContent::StructureAndData,
            "structureOnly" => TransferContent::StructureOnly,
            "dataOnly" => TransferContent::DataOnly,
            other => panic!("unknown content {other}"),
        };
        let target = case["target"].as_str();
        let reason = match case["result"].as_str() {
            None => None,
            Some("dataOnly") => Some(RebuildUnavailable::DataOnly),
            Some("unsupported") => Some(RebuildUnavailable::Unsupported),
            Some(other) => panic!("unknown reason {other}"),
        };
        assert_eq!(rebuild_unavailable_reason(content, target), reason, "{content:?} / {target:?}");
    }
}

#[test]
fn transfer_database_type_matches_vue() {
    let cases = cases("transferDatabaseTypeForConnection");
    assert!(cases.len() > 50, "fixture has {} cases", cases.len());
    for case in &cases {
        let config: ConnectionConfig = serde_json::from_value(case["config"].clone()).expect("config deserializes");
        let expected = case["result"].as_str().expect("result");
        assert_eq!(transfer_database_type(&config), expected, "{}", case["config"]);
    }
}
