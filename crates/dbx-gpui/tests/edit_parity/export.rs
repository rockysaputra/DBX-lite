//! Task 9: replays the Export menu, the export plan and the default file names recorded by
//! `scripts/gpui/edit-parity.mjs` (`exportMenu`, `exportPlan`, `exportFileName`).

use dbx_gpui::grid::export::plan::{
    allows_sql_split, default_file_name_at, export_path_with, file_filter, plan_file_name, sanitize_export_base_name,
    ExportFacts, ExportItem, ExportPath, NameFacts,
};
use dbx_gpui::grid::pagination::{export_menu_items, ExportMenuContext};
use dbx_gpui::grid::GridContext;
use dbx_gpui::i18n::{I18n, Locale};
use serde_json::Value;

use super::{cases, fixture};

/// `compactLocalTimestamp()` of the recorded clock.
fn timestamp() -> &'static str {
    fixture()["exportFileName"]["timestamp"].as_str().expect("timestamp")
}

#[test]
fn export_menu_matches_vue() {
    let english = I18n::new(Locale::En);
    let all = cases("exportMenu");
    assert!(all.len() >= 40, "every combination of the four flags");
    for case in all {
        let context = case["context"].as_str().unwrap_or("");
        let ctx = ExportMenuContext {
            full_result_export: case["fullExportResult"].as_bool().unwrap(),
            results_with_sql: context == "results" && case["sql"].as_str().is_some_and(|sql| !sql.trim().is_empty()),
            all_results: case["allExportResults"].as_u64().unwrap() > 1,
            multi_row: case["multiRow"].as_bool().unwrap(),
        };
        let got: Vec<Value> = export_menu_items(&ctx)
            .into_iter()
            .map(|entry| {
                let item = ExportItem::from_menu_key(entry.key).unwrap_or_else(|| panic!("{}", entry.key));
                serde_json::json!({
                    "value": item.menu_value(),
                    "label": english.translate(entry.key, &[]),
                    "separatorBefore": entry.separator_before,
                })
            })
            .collect();
        assert_eq!(Value::Array(got), case["items"], "{case}");
    }
}

/// The table name each recorded context gives `tableMeta.tableName`.
fn table_name(context: &str) -> Option<&'static str> {
    match context {
        "table data" => Some("users"),
        "table data with catalog" => Some("facts"),
        _ => None,
    }
}

#[test]
fn export_plan_matches_vue() {
    let all = cases("exportPlan");
    assert!(all.len() >= 100, "{} cases", all.len());
    for case in all {
        let name = case["item"].as_str().unwrap();
        let selected = !case["rowIds"].is_null();
        let item = ExportItem::from_vue_function(name, selected).unwrap_or_else(|| panic!("{name}"));
        assert_eq!(item.vue_function(), name, "{case}");
        let options = &case["contextOptions"];
        let context = if options["context"] == "table-data" { GridContext::TableData } else { GridContext::Results };
        let facts = ExportFacts {
            catalog: !options["catalog"].is_null(),
            has_query_request: options["hasQueryResultExportRequest"].as_bool().unwrap(),
            mongodb: false,
        };
        let path = export_path_with(context, selected, options["completeLocalResult"].as_bool().unwrap(), item, facts);

        let calls = case["calls"].as_array().unwrap();
        let written = calls.iter().find_map(|call| call["path"].as_str()).expect("one call writes the file");
        let want = match written {
            "TableFull" => ExportPath::TableFull,
            "QueryResultFull" => ExportPath::QueryResultFull,
            "LocalRows" => ExportPath::LocalRows,
            other => panic!("{other}"),
        };
        assert_eq!(path, want, "{case}");

        // The SQL INSERT question comes first, and only the whole table may split.
        let dialog = calls.iter().find(|call| call["fn"] == "showSqlInsertModeDialog");
        assert_eq!(dialog.is_some(), item.asks_sql_mode(), "{case}");
        if let Some(dialog) = dialog {
            let allow_split = dialog["options"]["allowSplit"].as_bool().unwrap_or(false);
            assert_eq!(allow_split, allows_sql_split(context, item), "{case}");
        }

        // The save panel: the suggested name and the filter.
        let save = calls.iter().find(|call| call["fn"] == "save").expect("a save panel");
        let names = NameFacts {
            table_name: table_name(case["context"].as_str().unwrap()),
            base_name: options["exportFileBaseName"].as_str(),
        };
        assert_eq!(save["options"]["defaultPath"], plan_file_name(item, path, names, timestamp()), "{case}");
        let (filter, extension) = file_filter(item, path, false);
        assert_eq!(save["options"]["filters"][0]["name"], filter, "{case}");
        assert_eq!(save["options"]["filters"][0]["extensions"][0], extension, "{case}");

        // The request a backend export sends carries the table / statement and the format.
        for call in calls.iter().filter(|call| call["path"] == "TableFull" || call["path"] == "QueryResultFull") {
            assert_eq!(call["request"]["format"], item.format.core_name(), "{case}");
            assert_eq!(call["request"]["connectionId"], "c1", "{case}");
        }
    }
}

#[test]
fn file_name_matches_vue() {
    let file = &fixture()["exportFileName"];
    for case in file["sanitize"].as_array().unwrap() {
        assert_eq!(sanitize_export_base_name(case["value"].as_str().unwrap()), case["sanitized"].as_str().unwrap());
    }
    let all = file["cases"].as_array().unwrap();
    assert!(all.len() >= 40);
    for case in all {
        let got = default_file_name_at(
            case["baseName"].as_str(),
            case["fallbackBaseName"].as_str().unwrap(),
            case["extension"].as_str().unwrap(),
            case["page"].as_bool().unwrap(),
            case["allResults"].as_bool().unwrap(),
            timestamp(),
        );
        assert_eq!(got, case["fileName"].as_str().unwrap(), "{case}");
    }
}
