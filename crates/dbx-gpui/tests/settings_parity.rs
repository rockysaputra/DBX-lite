//! Replays `tests/fixtures/settings-parity.json` (recorded by `scripts/gpui/settings-parity.mjs`
//! from `stores/settingsStore.ts`, `lib/settings/editorSettingsDraft.ts` and the `lib/` helpers it
//! imports) against `dbx_gpui::settings`, and scans `EditorSettingsDialog.vue` (`SD`) for the
//! Navigation / Data control order and the Reset Defaults lists.
//!
//! The date-time picker replay is `tests/date_time_picker_parity.rs`.

use dbx_gpui::settings::draft::json_same;
use dbx_gpui::settings::fields::{fields_for, SettingsStoreKind};
use dbx_gpui::settings::normalize::{
    self, copy_table_name_separator, global_date_time_pattern, hidden_table_prefixes, metadata_cache_memory_mb,
    redis_key_templates, table_column_template_fields, DATA_KEYS, NAVIGATION_KEYS,
    TABLE_COLUMN_TEMPLATE_DATABASE_TYPES,
};
use dbx_gpui::settings::reset::{self, ResetTarget};
use dbx_gpui::workspace::settings_page::SettingsCategory;
use serde_json::{Map, Value};

const FIXTURE: &str = include_str!("fixtures/settings-parity.json");
const CRATE: &str = env!("CARGO_MANIFEST_DIR");

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("fixture is JSON")
}

fn dialog_source() -> String {
    std::fs::read_to_string(format!("{CRATE}/../../apps/desktop/src/components/editor/EditorSettingsDialog.vue"))
        .expect("EditorSettingsDialog.vue")
}

/// Owner decision of 2026-11-18: `pageSize` and `tableOpenPageSize` fall back to 200, Vue to 100
/// (docs/gpui/parity-gaps.md). Only this one pair is exempt: Vue's fallback 100 against our 200.
/// An explicit 100 still gives 100 on both sides, so it is compared as before.
fn owner_page_size_fallback(key: &str, ours: &Value, vue: &Value) -> bool {
    matches!(key, "pageSize" | "tableOpenPageSize") && vue.as_u64() == Some(100) && ours.as_u64() == Some(200)
}

/// `normalize(input)[k] == output.get(k).unwrap_or(defaults[k])` for every recorded case and every
/// key of `keys` (all cases, so a legacy key recorded under another key's name is covered too).
/// Returns the number of cases recorded for `keys`.
fn replay(keys: &[&str]) -> usize {
    let fixture = fixture();
    let defaults = fixture["defaults"].as_object().unwrap();
    let mut failures = Vec::new();
    let mut own_cases = 0;
    for case in fixture["normalize"].as_array().unwrap() {
        let key = case["key"].as_str().unwrap();
        if keys.contains(&key) {
            own_cases += 1;
        }
        let input = case["input"].as_object().cloned().unwrap_or_default();
        let output = case["output"].as_object().unwrap();
        for k in keys {
            let expected = output.get(*k).unwrap_or_else(|| &defaults[*k]);
            let actual = normalize::value(&input, k).unwrap_or_else(|| panic!("{k} not normalized"));
            if !json_same(&actual, expected) && !owner_page_size_fallback(k, &actual, expected) {
                failures
                    .push(format!("{key} / {}: {k} = {actual}, Vue {expected}", case["name"].as_str().unwrap_or("")));
            }
        }
    }
    assert!(failures.is_empty(), "{} mismatches:\n{}", failures.len(), failures.join("\n"));
    own_cases
}

/// The recorded cases per key (for the report: at least 5 each).
fn case_counts(keys: &[&str]) -> Vec<(String, usize)> {
    let fixture = fixture();
    keys.iter()
        .map(|k| (k.to_string(), fixture["normalize"].as_array().unwrap().iter().filter(|c| c["key"] == *k).count()))
        .collect()
}

#[test]
fn navigation_normalisation_matches_vue() {
    let cases = replay(&NAVIGATION_KEYS);
    assert!(cases > 0);
    for (key, count) in case_counts(&NAVIGATION_KEYS) {
        assert!(count >= 5, "{key}: only {count} recorded cases");
    }
}

#[test]
fn data_normalisation_matches_vue() {
    let cases = replay(&DATA_KEYS);
    assert!(cases > 0);
    for (key, count) in case_counts(&DATA_KEYS) {
        assert!(count >= 5, "{key}: only {count} recorded cases");
    }
}

#[test]
fn field_helpers_match_vue() {
    let fixture = fixture();
    let helpers = &fixture["fieldHelpers"];
    for case in helpers["hiddenTablePrefixes"].as_array().unwrap() {
        let ours: Vec<Value> = hidden_table_prefixes(Some(&case["value"])).into_iter().map(Value::from).collect();
        assert_eq!(Value::Array(ours), case["result"], "{}", case["value"]);
    }
    for case in helpers["redisKeyTemplates"].as_array().unwrap() {
        let ours: Vec<Value> = redis_key_templates(Some(&case["value"])).into_iter().map(Value::from).collect();
        assert_eq!(Value::Array(ours), case["result"], "{}", case["value"]);
    }
    let separators = &helpers["copySeparators"];
    let options: Vec<&str> = separators["options"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(options, normalize::COPY_SEPARATOR_OPTIONS);
    for option in options {
        assert_eq!(normalize::copy_separator_label(option), separators["labels"][option].as_str().unwrap());
    }
    for case in separators["normalize"].as_array().unwrap() {
        assert_eq!(
            copy_table_name_separator(Some(&case["value"])),
            case["result"].as_str().unwrap(),
            "{}",
            case["value"]
        );
    }
    for case in helpers["metadataCacheMemoryMb"]["cases"].as_array().unwrap() {
        assert_eq!(
            metadata_cache_memory_mb(&case["value"]) as u64,
            case["result"].as_u64().unwrap(),
            "{}",
            case["value"]
        );
    }
    for case in helpers["globalDateTimePattern"].as_array().unwrap() {
        assert_eq!(
            global_date_time_pattern(Some(&case["value"])),
            case["result"].as_str().unwrap(),
            "{}",
            case["value"]
        );
    }
    let templates = &helpers["columnTemplates"];
    let types: Vec<&str> = templates["databaseTypes"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(types, TABLE_COLUMN_TEMPLATE_DATABASE_TYPES);
    assert_eq!(templates["emptyDataType"], normalize::EMPTY_TABLE_COLUMN_TEMPLATE_DATA_TYPE);
    for case in templates["cases"].as_array().unwrap() {
        let ours: Vec<Value> =
            table_column_template_fields(Some(&case["input"])).into_iter().map(Value::from).collect();
        assert_eq!(Value::Array(ours), case["normalized"], "{}", case["input"]);
    }
}

#[test]
fn draft_number_normalizers_match_vue() {
    let fixture = fixture();
    for case in fixture["pageSizeDraft"].as_array().unwrap() {
        let ours = dbx_gpui::settings::draft::normalized_draft_value("pageSize", &case["value"]);
        assert!(
            json_same(&ours, &case["result"]) || owner_page_size_fallback("pageSize", &ours, &case["result"]),
            "{}: {ours}",
            case["value"]
        );
    }
    for case in fixture["queryResultMaxRowsDraft"].as_array().unwrap() {
        let ours = dbx_gpui::settings::draft::normalized_draft_value("queryResultMaxRows", &case["value"]);
        assert!(json_same(&ours, &case["result"]), "{}: {ours}", case["value"]);
    }
    for case in fixture["duckDbWorkerMaxProcesses"].as_array().unwrap() {
        assert_eq!(
            normalize::duckdb_worker_max_processes(&case["value"]) as u64,
            case["result"].as_u64().unwrap(),
            "{}",
            case["value"]
        );
    }
    let bounds = &fixture["bounds"];
    assert_eq!(bounds["DEFAULT_SIDEBAR_TABLE_PAGE_SIZE"], normalize::DEFAULT_SIDEBAR_TABLE_PAGE_SIZE);
    assert_eq!(bounds["SIDEBAR_INDENT_MIN"].as_f64(), Some(normalize::SIDEBAR_INDENT_MIN));
    assert_eq!(bounds["SIDEBAR_INDENT_MAX"].as_f64(), Some(normalize::SIDEBAR_INDENT_MAX));
    assert_eq!(bounds["SIDEBAR_FONT_SIZE_MIN"].as_f64(), Some(normalize::SIDEBAR_FONT_SIZE_MIN));
    assert_eq!(bounds["SIDEBAR_FONT_SIZE_MAX"].as_f64(), Some(normalize::SIDEBAR_FONT_SIZE_MAX));
    assert_eq!(bounds["DUCKDB_WORKER_MAX_PROCESSES_MIN"].as_f64(), Some(normalize::DUCKDB_WORKER_MAX_PROCESSES_MIN));
    assert_eq!(bounds["DUCKDB_WORKER_MAX_PROCESSES_MAX"].as_f64(), Some(normalize::DUCKDB_WORKER_MAX_PROCESSES_MAX));
}

/// The `<Label>{{ t("settings.…") }}` keys of one `SD` section, in source order.
fn section_labels(src: &str, tab: &str) -> Vec<String> {
    let marker = format!("<section v-else-if=\"activeSettingsTab === '{tab}'\"");
    let start = src.find(&marker).unwrap_or_else(|| panic!("{tab} section"));
    let rest = &src[start + marker.len()..];
    let end = rest.find("<section v-else-if=\"activeSettingsTab === '").unwrap_or(rest.len());
    let label = regex::Regex::new(r#"<Label\b[^>]*>\s*\{\{\s*t\("(settings\.[A-Za-z0-9]+)"\)"#).unwrap();
    label.captures_iter(&rest[..end]).map(|c| c[1].to_string()).collect()
}

#[test]
fn navigation_controls_in_vue_order() {
    let vue = section_labels(&dialog_source(), "navigation");
    let ours: Vec<&str> = fields_for(SettingsCategory::Navigation).iter().map(|f| f.label_key).collect();
    assert_eq!(ours, vue);
    // `sidebarTablePageSize` is the desktop `sidebar_table_page_size`.
    let page_size = fields_for(SettingsCategory::Navigation).last().unwrap();
    assert_eq!((page_size.store, page_size.key), (SettingsStoreKind::Desktop, "sidebar_table_page_size"));
}

#[test]
fn data_controls_in_vue_order() {
    // `webSqlFileUploadMaxMb` sits in a `v-if="isWeb"` block: not on desktop.
    let vue: Vec<String> = section_labels(&dialog_source(), "data")
        .into_iter()
        .filter(|key| key != "settings.webSqlFileUploadMaxMb")
        .collect();
    let ours: Vec<&str> = fields_for(SettingsCategory::Data).iter().map(|f| f.label_key).collect();
    assert_eq!(ours, vue);
    let desktop: Vec<&str> = fields_for(SettingsCategory::Data)
        .iter()
        .filter(|f| f.store == SettingsStoreKind::Desktop)
        .map(|f| f.key)
        .collect();
    assert_eq!(
        desktop,
        ["duckdb_worker_process_isolation", "duckdb_worker_max_processes", "metadata_cache_max_memory_mb"]
    );
}

/// `resetDefaultsForTab`: per tab, the `<ref>.value = …` lines in source order.
fn dialog_reset_refs(src: &str) -> Vec<(String, Vec<String>)> {
    let start = src.find("function resetDefaultsForTab(tab: SettingsCategory) {").expect("resetDefaultsForTab");
    let body =
        &src[start..start + src[start..].find("\nfunction resetAllDefaults").expect("end of resetDefaultsForTab")];
    let tab_line = regex::Regex::new(r#"if \(tab === "([a-z]+)"\)"#).unwrap();
    let assignment = regex::Regex::new(r"^\s*([A-Za-z]+)\.value = ").unwrap();
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    for line in body.lines() {
        if let Some(c) = tab_line.captures(line) {
            out.push((c[1].to_string(), Vec::new()));
        } else if let (Some(c), Some(last)) = (assignment.captures(line), out.last_mut()) {
            last.1.push(c[1].to_string());
        }
    }
    out
}

fn category(value: &str) -> SettingsCategory {
    dbx_gpui::workspace::settings_page::SETTINGS_NAV
        .into_iter()
        .find(|c| c.value() == value)
        .unwrap_or_else(|| panic!("unknown tab {value}"))
}

#[test]
fn reset_lists_match_dialog_source() {
    let tabs = dialog_reset_refs(&dialog_source());
    assert_eq!(
        tabs.iter().map(|(tab, _)| tab.as_str()).collect::<Vec<_>>(),
        ["editor", "formatter", "appearance", "navigation", "data", "shortcuts", "snippets", "about"]
    );
    let fixture = fixture();
    for (tab, refs) in &tabs {
        let ours = reset::entries(category(tab));
        let our_refs: Vec<&str> = ours.iter().map(|e| e.vue_ref).collect();
        assert_eq!(our_refs, *refs, "{tab}: refs");
        // The store and key of each line, as the generator parsed them.
        let recorded = fixture["resetDefaults"][tab.as_str()].as_array().unwrap();
        assert_eq!(recorded.len(), ours.len(), "{tab}");
        for (entry, vue) in ours.iter().zip(recorded) {
            assert_eq!(entry.vue_ref, vue["ref"].as_str().unwrap(), "{tab}");
            let (store, key) = match entry.target {
                ResetTarget::Editor(key) => ("editor", Some(key)),
                ResetTarget::Desktop(key) => ("desktop", Some(key)),
                ResetTarget::Dialog(_) => ("dialog", None),
            };
            assert_eq!(store, vue["store"].as_str().unwrap(), "{tab} {}", entry.vue_ref);
            assert_eq!(key, vue["key"].as_str(), "{tab} {}", entry.vue_ref);
        }
    }
    // Navigation resets these too, but not `sidebarConnectionSortMode`; Data keeps the schemes.
    let keys = |tab| -> Vec<&'static str> {
        reset::entries(tab)
            .iter()
            .filter_map(|e| match e.target {
                ResetTarget::Editor(key) | ResetTarget::Desktop(key) => Some(key),
                ResetTarget::Dialog(_) => None,
            })
            .collect()
    };
    let navigation = keys(SettingsCategory::Navigation);
    for key in
        ["updateNotificationsEnabled", "toolbarItems", "generateSqlIncludeDatabaseName", "formatSqlOnSqlFileSave"]
    {
        assert!(navigation.contains(&key), "{key}");
    }
    assert!(!navigation.contains(&"sidebarConnectionSortMode"));
    assert!(!keys(SettingsCategory::Data).contains(&"dataGridTypeColorSchemes"));
}

#[test]
fn defaults_match_vue_for_navigation_and_data() {
    let fixture = fixture();
    let defaults = fixture["defaults"].as_object().unwrap();
    for key in NAVIGATION_KEYS.iter().chain(DATA_KEYS.iter()) {
        let ours = normalize::value(&Map::new(), key).unwrap();
        assert!(
            json_same(&ours, &defaults[*key]) || owner_page_size_fallback(key, &ours, &defaults[*key]),
            "{key}: {ours} vs {}",
            defaults[*key]
        );
    }
}

/// The column-template grid's row model (`tableColumnTemplateRowsFromSettings` and
/// `tableColumnTemplateRowsToSettings`) against the recorded rows; ids are random in Vue and
/// ignored here.
#[test]
fn column_template_rows_match_vue() {
    use dbx_gpui::workspace::settings_page::column_templates::{
        rows_from_settings, rows_to_settings, GridRow, Override,
    };
    let fixture = fixture();
    let cases = fixture["fieldHelpers"]["columnTemplates"]["cases"].as_array().unwrap();
    let strings = |value: &Value| -> Vec<String> {
        value.as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default()
    };
    let mut checked = 0;
    for case in cases {
        let mut id = 0;
        let ours = rows_from_settings(&strings(&case["input"]), &mut id);
        let vue = case["rows"].as_array().unwrap();
        assert_eq!(ours.len(), vue.len(), "{}", case["input"]);
        let mut vue_rows = Vec::new();
        for (ours, vue) in ours.iter().zip(vue) {
            assert_eq!(ours.name, vue["name"].as_str().unwrap(), "{}", case["input"]);
            assert_eq!(ours.default_value, vue["defaultValue"].as_str().unwrap());
            assert_eq!(ours.required, vue["required"].as_bool().unwrap());
            assert_eq!(ours.comment, vue["comment"].as_str().unwrap());
            let overrides: Vec<(&str, &str)> = vue["overrides"]
                .as_array()
                .unwrap()
                .iter()
                .map(|o| (o["databaseType"].as_str().unwrap(), o["dataType"].as_str().unwrap()))
                .collect();
            let ours_overrides: Vec<(&str, &str)> =
                ours.overrides.iter().map(|o| (o.database_type.as_str(), o.data_type.as_str())).collect();
            assert_eq!(ours_overrides, overrides, "{}", case["input"]);
            vue_rows.push(GridRow {
                id: 0,
                name: vue["name"].as_str().unwrap().to_string(),
                default_value: vue["defaultValue"].as_str().unwrap().to_string(),
                required: vue["required"].as_bool().unwrap(),
                comment: vue["comment"].as_str().unwrap().to_string(),
                overrides: overrides
                    .iter()
                    .map(|(db, ty)| Override { id: 0, database_type: db.to_string(), data_type: ty.to_string() })
                    .collect(),
            });
        }
        assert_eq!(rows_to_settings(&vue_rows), strings(&case["rowsToSettings"]), "{}", case["input"]);
        assert_eq!(rows_to_settings(&ours), strings(&case["rowsToSettings"]), "{}", case["input"]);
        checked += 1;
    }
    assert!(checked >= 10);
}
