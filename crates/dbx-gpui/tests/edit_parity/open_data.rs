//! Task 2: replays the data-tab open policy and the table SELECT options recorded by
//! `scripts/gpui/edit-parity.mjs` (`reuseMode`, `defaultReuseMode`, `findExistingDataTab`,
//! `doubleClickAction`, `tableSelectSql`).

use dbx_core::db::ColumnInfo;
use dbx_core::models::connection::DatabaseType;
use dbx_gpui::table_data::open_policy::{
    can_activate_existing_data_tab, can_apply_data_tab_metadata, data_tab_metadata_needs_refresh, double_click_action,
    find_existing_data_tab, Activation, DataTabInfo, DataTabReuseMode, DataTabTarget, ExistingMatch, OpenMode,
    TabMetaIdentity,
};
use dbx_gpui::table_data::sql::{table_select_options, TableSelectInput};
use dbx_gpui::table_data::TableMeta;
use serde_json::{json, Value};

use super::{cases, fixture};

fn opt_string(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn reuse(value: &Value) -> DataTabReuseMode {
    DataTabReuseMode::parse(value.as_str().expect("reuse mode")).expect("known reuse mode")
}

fn tab_info(tab: &Value) -> DataTabInfo {
    let meta = tab.get("tableMeta").filter(|meta| meta.is_object()).map(|meta| TabMetaIdentity {
        table_name: meta["tableName"].as_str().unwrap_or_default().to_owned(),
        schema: opt_string(&meta["schema"]),
        catalog: opt_string(&meta["catalog"]),
    });
    let result = tab.get("result").filter(|result| result.is_object());
    DataTabInfo {
        id: tab["id"].as_str().unwrap_or_default().to_owned(),
        is_data: tab["mode"].as_str().unwrap_or("data") == "data",
        connection_id: tab["connectionId"].as_str().unwrap_or_default().to_owned(),
        database: tab["database"].as_str().unwrap_or_default().to_owned(),
        catalog: opt_string(&tab["catalog"]),
        schema: opt_string(&tab["schema"]),
        title: tab["title"].as_str().unwrap_or_default().to_owned(),
        meta,
        pinned: tab["pinned"].as_bool().unwrap_or(false),
        is_executing: tab["isExecuting"].as_bool().unwrap_or(false),
        is_cancelling: tab["isCancelling"].as_bool().unwrap_or(false),
        is_explaining: tab["isExplaining"].as_bool().unwrap_or(false),
        has_txn_session: tab["txnSessionId"].is_string(),
        pending_changes: tab["pendingDataChangeCount"].as_u64().unwrap_or(0) as usize,
        has_draft: tab["hasPendingDataEditorDraft"].as_bool().unwrap_or(false),
        has_result: result.is_some(),
        result_is_error: result.is_some_and(|result| result["execution_error"].as_bool() == Some(true)),
        has_results: tab["results"].as_array().is_some_and(|results| !results.is_empty()),
    }
}

fn target(value: &Value) -> DataTabTarget {
    DataTabTarget {
        connection_id: value["connectionId"].as_str().unwrap_or_default().to_owned(),
        database: value["database"].as_str().unwrap_or_default().to_owned(),
        schema: opt_string(&value["schema"]),
        catalog: opt_string(&value["catalog"]),
        table_name: value["tableName"].as_str().unwrap_or_default().to_owned(),
    }
}

#[test]
fn reuse_policy_matches_vue() {
    for case in cases("reuseMode") {
        let value = (!case["value"].is_null()).then_some(&case["value"]);
        let legacy = (!case["legacy"].is_null()).then_some(&case["legacy"]);
        assert_eq!(DataTabReuseMode::normalize(value, legacy).as_str(), case["mode"].as_str().unwrap(), "{case}");
    }
    assert_eq!(DataTabReuseMode::default().as_str(), fixture()["defaultReuseMode"].as_str().unwrap());

    let policy = &fixture()["findExistingDataTab"];
    let tabs: Vec<DataTabInfo> = policy["tabs"].as_array().unwrap().iter().map(tab_info).collect();
    let found = policy["cases"].as_array().unwrap();
    assert!(found.len() > 200, "every target, mode, reuse and active tab");
    for case in found {
        let mode = if case["openMode"] == "new-tab" { OpenMode::NewTab } else { OpenMode::Reuse };
        let got = find_existing_data_tab(
            &tabs,
            &target(&case["target"]),
            mode,
            reuse(&case["reuseMode"]),
            case["activeTabId"].as_str(),
        );
        let got = got.map(|(index, matched)| {
            json!({
                "tabId": tabs[index].id,
                "match": match matched { ExistingMatch::SameTable => "same-table", ExistingMatch::ActiveTab => "active-tab" },
            })
        });
        assert_eq!(got.unwrap_or(Value::Null), case["match"], "{case}");
    }
    for case in policy["canApplyMetadata"].as_array().unwrap() {
        let tab = tabs.iter().find(|tab| tab.id == case["tabId"].as_str().unwrap());
        assert_eq!(
            can_apply_data_tab_metadata(tab, &target(&case["target"])),
            case["canApply"].as_bool().unwrap(),
            "{case}"
        );
    }
    for case in policy["needsRefresh"].as_array().unwrap() {
        let tab = &case["tab"];
        let has_columns = tab["tableMeta"]["columns"].as_array().is_some_and(|columns| !columns.is_empty());
        let got = data_tab_metadata_needs_refresh(
            has_columns,
            tab["tableMetaUpdatedAt"].as_u64(),
            case["maxAgeMs"].as_u64().unwrap(),
            case["now"].as_u64().unwrap(),
        );
        assert_eq!(got, case["needsRefresh"].as_bool().unwrap(), "{case}");
    }
}

#[test]
fn double_click_matches_vue() {
    let cases = cases("doubleClickAction");
    assert_eq!(cases.len(), 36);
    for case in cases {
        let tab = (!case["tabState"].is_null()).then(|| tab_info(&case["tabState"]));
        let activation = if case["activation"] == "double" { Activation::Double } else { Activation::Single };
        let got = double_click_action(tab.as_ref(), activation, reuse(&case["reuseMode"]));
        assert_eq!(got.as_str(), case["action"].as_str().unwrap(), "{case}");
        if let Some(tab) = &tab {
            assert_eq!(can_activate_existing_data_tab(tab, true), case["canActivate"].as_bool().unwrap(), "{case}");
        }
    }
}

/// The options Vue hands to `buildTableSelectSql` for a page (`buildTableSql`), from the tab's
/// metadata, the connection and the page; the GPUI side builds them with the large-value
/// preview on, as Vue does (the runtime switch is `LARGE_VALUE_PREVIEW_ENABLED`).
#[test]
fn table_select_sql_matches_core() {
    let cases = cases("tableSelectSql");
    assert_eq!(cases.len(), 15);
    for case in cases {
        let want = &case["options"];
        let connection = &case["connection"];
        if want.is_null() || want.as_object().is_some_and(|options| options.is_empty()) {
            // VictoriaMetrics: Vue's wrapper (`tableSelectSql.ts:301`) never calls the backend;
            // dbx-core builds the same metric selector itself.
            assert_eq!(connection["db_type"], "victoriametrics");
            continue;
        }
        let db: Option<DatabaseType> = serde_json::from_value(connection["db_type"].clone()).ok();
        let meta_json = &case["tableMeta"];
        let columns: Vec<ColumnInfo> = serde_json::from_value(meta_json["columns"].clone()).expect("columns");
        let meta = TableMeta {
            catalog: opt_string(&meta_json["catalog"]),
            database: meta_json["database"].as_str().unwrap_or("app").to_owned(),
            schema: opt_string(&meta_json["schema"]),
            table_name: meta_json["tableName"].as_str().unwrap().to_owned(),
            table_type: meta_json["tableType"].as_str().unwrap_or_default().to_owned(),
            columns,
            indexes: Vec::new(),
            primary_keys: serde_json::from_value(meta_json["primaryKeys"].clone()).expect("keys"),
        };
        let page = &case["page"];
        let include_database_name = connection["includeDatabaseName"].as_bool().unwrap_or(false);
        let input = TableSelectInput {
            db_type: db,
            driver_profile: connection["driver_profile"].as_str(),
            identifier_quote: connection["identifierQuote"].as_str(),
            meta: &meta,
            include_database_name,
            where_input: page["whereInput"].as_str(),
            order_by: page["orderBy"].as_str(),
        };
        let limit = page["limit"].as_u64().unwrap() as usize;
        let offset = page["offset"].as_u64().unwrap() as usize;
        let got = serde_json::to_value(table_select_options(&input, limit, offset, true)).expect("options");
        let name = case["name"].as_str().unwrap();
        assert_eq!(want["includeDatabaseName"].as_bool(), Some(include_database_name), "{name}");
        let empty_list = |value: &Value| value.is_null() || value.as_array().is_some_and(|list| list.is_empty());
        for (key, want_value) in want.as_object().unwrap() {
            if key == "includeDatabaseName" {
                continue;
            }
            let got_value = got.get(key).cloned().unwrap_or(Value::Null);
            if matches!(key.as_str(), "columns" | "columnTypes") && empty_list(want_value) {
                assert!(empty_list(&got_value), "{name}: {key} = {got_value}");
                continue;
            }
            assert_eq!(&got_value, want_value, "{name}: {key}");
        }
        // No preview options where Vue sent none.
        for key in ["columnTypes", "largeValuePreviewSize"] {
            if want.get(key).is_none() {
                assert!(got.get(key).is_none_or(empty_list), "{name}: unexpected {key}");
            }
        }
    }
}
