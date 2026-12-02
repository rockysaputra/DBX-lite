//! Replays `fixtures/format-parity.json` (recorded from the Vue formatter modules by
//! `scripts/gpui/format-parity.mjs`) through the embedded QuickJS formatter engine and
//! asserts byte equality (P2.8 Ruling Q1).

use dbx_core::models::connection::DatabaseType;
use dbx_gpui::sql_format::config::SqlFormatterSettings;
use dbx_gpui::sql_format::dialect::{can_format_db_type, dialect_for_db_type};
use dbx_gpui::sql_format::{can_format, dialect_for, FormatDialect, FormatError, SqlFormatEngine, StructuredFormat};
use futures::executor::block_on;
use serde_json::Value;

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/format-parity.json")).expect("format-parity.json is valid JSON")
}

fn cases<'a>(fixture: &'a Value, key: &str) -> &'a [Value] {
    fixture[key].as_array().unwrap_or_else(|| panic!("fixture lacks {key}"))
}

fn text(case: &Value, key: &str) -> String {
    case[key].as_str().unwrap_or_else(|| panic!("case lacks {key}: {}", case["name"])).to_owned()
}

fn dialect(case: &Value) -> FormatDialect {
    FormatDialect::from_name(case["dialect"].as_str().unwrap()).expect("known dialect")
}

/// The Vue outcome, mapped the way the engine maps a thrown error.
fn expected(case: &Value) -> Result<String, FormatError> {
    if let Some(ok) = case.get("ok") {
        return Ok(ok.as_str().expect("ok is text").to_owned());
    }
    let error = &case["error"];
    let message = error["message"].as_str().unwrap_or_default();
    if error["name"] == "UnsupportedStructuredInputError" {
        Err(FormatError::UnsupportedStructured(error["detectedType"].as_str().unwrap_or("xml").to_owned()))
    } else if message == "SQL is too large to format safely." {
        Err(FormatError::TooLarge)
    } else {
        Err(FormatError::Engine(message.to_owned()))
    }
}

fn report(kind: &str, total: usize, failures: Vec<String>) {
    assert!(
        failures.is_empty(),
        "{} of {total} {kind} cases differ from Vue:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn format_parity_matches_vue() {
    let fixture = fixture();
    let engine = SqlFormatEngine::new();
    let format = cases(&fixture, "format");
    assert!(format.len() >= 400, "format has {} cases", format.len());
    let mut failures = Vec::new();
    for case in format {
        let sql = text(case, "sql");
        // A missing settings argument is Vue's default parameter (DEFAULT_SQL_FORMATTER_SETTINGS).
        let settings = case.get("settings").cloned().unwrap_or_else(|| SqlFormatterSettings::default().to_value());
        let actual = match case["fn"].as_str().unwrap() {
            "formatSqlText" => block_on(engine.format(sql, dialect(case), settings)),
            "formatSqlForEditing" => block_on(engine.format_for_editing(sql, dialect(case), settings)),
            "formatSqlForDisplay" => block_on(engine.format_for_display(sql, dialect(case), settings)),
            other => panic!("unknown fn {other}"),
        };
        let expected = expected(case);
        if actual != expected {
            failures.push(format!(
                "- {}\n    vue:   {:?}\n    gpui:  {:?}",
                case["name"],
                expected.map_err(|e| e.to_string()),
                actual.map_err(|e| e.to_string())
            ));
        }
    }
    report("format", format.len(), failures);
}

#[test]
fn compress_parity_matches_vue() {
    let fixture = fixture();
    let engine = SqlFormatEngine::new();
    let compress = cases(&fixture, "compress");
    assert!(compress.len() >= 120, "compress has {} cases", compress.len());
    let mut failures = Vec::new();
    for case in compress {
        let actual = block_on(engine.compress(text(case, "sql"), dialect(case)));
        let expected = expected(case);
        if actual != expected {
            failures.push(format!(
                "- {}\n    vue:   {:?}\n    gpui:  {:?}",
                case["name"],
                expected.map_err(|e| e.to_string()),
                actual.map_err(|e| e.to_string())
            ));
        }
    }
    report("compress", compress.len(), failures);
}

#[test]
fn structured_parity_matches_vue() {
    let fixture = fixture();
    let engine = SqlFormatEngine::new();
    for case in cases(&fixture, "structured") {
        let indent = case["indentSize"].as_u64().unwrap() as usize;
        let actual =
            block_on(engine.auto_format(text(case, "text"), indent, case["useTabs"].as_bool().unwrap())).unwrap();
        let result = &case["result"];
        let expected = match result["kind"].as_str().unwrap() {
            "sql" => StructuredFormat::Sql,
            "json" => StructuredFormat::Json(text(result, "formatted")),
            "xml" => StructuredFormat::Xml(text(result, "formatted")),
            "unsupported" => StructuredFormat::Unsupported(text(result, "detectedType")),
            other => panic!("unknown kind {other}"),
        };
        assert!(actual == expected, "{}: structured result differs from Vue", case["name"]);
    }
}

#[test]
fn parse_config_parity_matches_vue() {
    let fixture = fixture();
    let engine = SqlFormatEngine::new();
    for case in cases(&fixture, "parseConfig") {
        let actual = block_on(engine.parse_config(text(case, "text"))).unwrap();
        let result = &case["result"];
        let expected = if result["ok"] == Value::Bool(true) {
            Ok(SqlFormatterSettings::from_normalized(&result["settings"]).expect("Vue settings fit the Rust model"))
        } else {
            Err(text(result, "message"))
        };
        assert_eq!(actual, expected, "{}", case["name"]);
    }
}

#[test]
fn normalize_and_serialize_parity_matches_vue() {
    let fixture = fixture();
    let engine = SqlFormatEngine::new();
    assert_eq!(SqlFormatterSettings::default().to_value(), fixture["defaults"], "DEFAULT_SQL_FORMATTER_SETTINGS");
    for case in cases(&fixture, "normalize") {
        let expected = SqlFormatterSettings::from_normalized(&case["result"]).expect("Vue settings fit the Rust model");
        assert_eq!(expected.to_value(), case["result"], "{}: Rust model round trip", case["name"]);
        assert_eq!(block_on(engine.normalize_config(case["value"].clone())).unwrap(), expected, "{}", case["name"]);
        assert_eq!(
            block_on(engine.serialize_config(case["value"].clone())).unwrap(),
            text(case, "serialized"),
            "{}",
            case["name"]
        );
    }
}

#[test]
fn dialect_mapping_matches_vue_for_every_database_type() {
    let fixture = fixture();
    let vue: std::collections::HashMap<&str, &Value> =
        cases(&fixture, "dialects").iter().map(|c| (c["dbType"].as_str().unwrap(), c)).collect();
    for case in vue.values() {
        let db = case["dbType"].as_str();
        assert_eq!(dialect_for_db_type(db).as_str(), case["dialect"].as_str().unwrap(), "{db:?}");
        assert_eq!(can_format_db_type(db), case["canFormat"].as_bool().unwrap(), "{db:?}");
    }
    for db in DatabaseType::ALL {
        let case = vue.get(db.as_str()).unwrap_or_else(|| panic!("fixture lacks {}", db.as_str()));
        assert_eq!(dialect_for(Some(*db)).as_str(), case["dialect"].as_str().unwrap(), "{}", db.as_str());
        assert_eq!(can_format(Some(*db)), case["canFormat"].as_bool().unwrap(), "{}", db.as_str());
    }
    assert_eq!(dialect_for(None).as_str(), fixture["noDatabase"]["dialect"].as_str().unwrap());
    assert_eq!(can_format(None), fixture["noDatabase"]["canFormat"].as_bool().unwrap());
}
