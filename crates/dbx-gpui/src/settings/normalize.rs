//! `normalizeEditorSettings` (`stores/settingsStore.ts:1393-1647`) for the keys of the Settings
//! Navigation and Data tabs, plus the helpers it calls from `lib/` (each cited below). The other
//! keys keep their typed getters on [`EditorSettingsView`](super::editor::EditorSettingsView).
//!
//! [`value`] returns what `normalizeEditorSettings(stored)[key]` returns for every key in
//! [`NAVIGATION_KEYS`] and [`DATA_KEYS`]; `tests/settings_parity.rs` replays the recorded cases.

use serde_json::{Map, Value};

use super::editor::{
    bool_or_default, default_of, enum_or_default, js_number, js_round, normalize_toolbar_items, nullish_or_default,
    number_value,
};
use crate::query::rules::{js_trim, normalize_page_size_setting, normalize_query_result_max_rows};

/// The editor-settings keys of the Navigation tab: its controls (`SD:6323-6741`) and the keys its
/// Reset Defaults list touches (`SD:1714-1740`, including `updateNotificationsEnabled`,
/// `toolbarItems`, `generateSql*` and `formatSqlOnSqlFileSave`). `sidebar_table_page_size` is a
/// desktop setting.
pub const NAVIGATION_KEYS: [&str; 25] = [
    "sidebarActivation",
    "sidebarObjectDisplay",
    "routineSourceOpenMode",
    "sidebarTableSearchEnabled",
    "autoSelectActiveSidebarNode",
    "sidebarBrowseObjectsOnDatabaseActivation",
    "openTabsRestoreMode",
    "disconnectTabHandlingMode",
    "dataTabReuseMode",
    "openDataTabsNextToActive",
    "prefillNewQueryWithSelect",
    "generateSqlIncludeDatabaseName",
    "generateSqlQuoteIdentifiers",
    "formatSqlOnSqlFileSave",
    "clickTableNavigationTarget",
    "updateNotificationsEnabled",
    "sidebarObjectInfoMode",
    "sidebarAllowHorizontalScroll",
    "sidebarShowTooltips",
    "sidebarIndent",
    "sidebarFontSize",
    "sidebarHiddenTablePrefixes",
    "sidebarCopyTableNameSeparator",
    "sidebarCopyTableNameIncludeSchema",
    "toolbarItems",
];

/// The editor-settings keys of the Data tab (`SD:6742-7495`) and its Reset Defaults list
/// (`SD:1741-1779`), plus `dataGridTypeColorSchemes`, which the scheme dialog edits. The desktop
/// keys (`duckdb_worker_*`, `metadata_cache_max_memory_mb`) are not here.
pub const DATA_KEYS: [&str; 36] = [
    "showColumnCommentsInHeader",
    "showColumnTypesInHeader",
    "dataGridShowTransposeFieldMetadata",
    "colorizeDataGridCellTypes",
    "dataGridTypeColorSchemes",
    "activeDataGridTypeColorSchemeId",
    "showIndexIndicatorsInHeader",
    "compactColumnHeaderActions",
    "dataGridQuickEntry",
    "dataGridFilterEditorView",
    "dataGridKeepFilterEditorExpanded",
    "dataGridTextFilterPanelHeight",
    "defaultAutoKeepResults",
    "multiStatementDefaultView",
    "dataGridAutoTransposeSingleRow",
    "dataGridCellDetailButtonVisible",
    "dataGridCrosshairHighlight",
    "flatteningMultiLineText",
    "dataGridShowWhitespace",
    "pageSize",
    "tableOpenPageSize",
    "queryResultMaxRowsEnabled",
    "queryResultMaxRows",
    "infiniteScroll",
    "regexMaxMatchCount",
    "autoCalculateTotalRows",
    "tableColumnTemplateFields",
    "redisKeyTemplates",
    "exportBatchSize",
    "csvQuoteMode",
    "globalDateTimeDisplayFormat",
    "globalDateTimeExportFormat",
    "globalDateTimeImportFormat",
    "exportRowLimitEnabled",
    "exportRowLimit",
    "queryExportKeysetOptimizationEnabled",
];

// ---------------------------------------------------------------- bounds (settingsStore.ts:661-669)

pub const SIDEBAR_FONT_SIZE_MIN: f64 = 9.;
pub const SIDEBAR_FONT_SIZE_MAX: f64 = 24.;
pub const SIDEBAR_INDENT_MIN: f64 = 4.;
pub const SIDEBAR_INDENT_MAX: f64 = 32.;
/// `DATA_GRID_TEXT_FILTER_PANEL_HEIGHT_*` (`lib/dataGrid/dataGridTextFilterPanel.ts`).
pub const TEXT_FILTER_PANEL_HEIGHT_MIN: f64 = 96.;
pub const TEXT_FILTER_PANEL_HEIGHT_MAX: f64 = 420.;
/// `DEFAULT_SIDEBAR_TABLE_PAGE_SIZE` (`settingsStore.ts:100`).
pub const DEFAULT_SIDEBAR_TABLE_PAGE_SIZE: usize = 1000;
/// `DUCKDB_WORKER_MAX_PROCESSES_*` (`settingsStore.ts:101-103`).
pub const DUCKDB_WORKER_MAX_PROCESSES_MIN: f64 = 1.;
pub const DUCKDB_WORKER_MAX_PROCESSES_MAX: f64 = 16.;
/// `METADATA_CACHE_MIN_MEMORY_MB` / `METADATA_CACHE_HARD_MAX_MEMORY_MB` (`lib/metadata/metadataRuntimeCache.ts`).
pub const METADATA_CACHE_MIN_MEMORY_MB: f64 = 16.;
pub const METADATA_CACHE_HARD_MAX_MEMORY_MB: f64 = 512.;

/// `COLUMN_NAME_COPY_SEPARATOR_OPTIONS` (`lib/dataGrid/dataGridColumnNameCopy.ts`), in order.
pub const COPY_SEPARATOR_OPTIONS: [&str; 4] = ["tab", "comma", "newline", "comma-newline"];

/// `COLUMN_NAME_COPY_SEPARATOR_LABELS`: what the select shows (escaped).
pub fn copy_separator_label(option: &str) -> &'static str {
    match option {
        "tab" => "\\t",
        "newline" => "\\n",
        "comma-newline" => ",\\n",
        _ => ",",
    }
}

/// `DATA_GRID_TYPE_COLOR_KEYS`: every visual kind but `unknown`, in `DATA_GRID_TYPE_VISUAL_KINDS` order.
pub const TYPE_COLOR_KEYS: [&str; 9] =
    ["integer", "numeric", "string", "boolean", "temporal", "structured", "identifier", "binary", "spatial"];
/// `DEFAULT_DATA_GRID_TYPE_COLORS_LIGHT` (`lib/dataGrid/dataGridTypeColorScheme.ts:33`).
pub const DEFAULT_TYPE_COLORS_LIGHT: [&str; 9] =
    ["#1d4ed8", "#0e7490", "#166534", "#c2410c", "#7e22ce", "#be185d", "#92400e", "#b91c1c", "#047857"];
/// `DEFAULT_DATA_GRID_TYPE_COLORS_DARK`.
pub const DEFAULT_TYPE_COLORS_DARK: [&str; 9] =
    ["#93c5fd", "#67e8f9", "#86efac", "#fdba74", "#d8b4fe", "#f9a8d4", "#fcd34d", "#fca5a5", "#6ee7b7"];
/// `DATA_GRID_TYPE_COLOR_SCHEME_AUTO_ID`.
pub const TYPE_COLOR_SCHEME_AUTO_ID: &str = "auto";

/// `TABLE_COLUMN_TEMPLATE_DATABASE_TYPES` (`lib/table/tableColumnTemplates.ts:30`): the manifest
/// types whose structure editor can create tables, without `manticoresearch`. The fixture records
/// the list (`fieldHelpers.columnTemplates.databaseTypes`); `tests/settings_parity.rs` checks it.
pub const TABLE_COLUMN_TEMPLATE_DATABASE_TYPES: [&str; 35] = [
    "mysql",
    "postgres",
    "sqlite",
    "rqlite",
    "turso",
    "duckdb",
    "clickhouse",
    "sqlserver",
    "oracle",
    "doris",
    "starrocks",
    "redshift",
    "dameng",
    "kingbase",
    "highgo",
    "uxdb",
    "vastbase",
    "goldendb",
    "databend",
    "gaussdb",
    "kwdb",
    "yashandb",
    "vertica",
    "firebird",
    "opengauss",
    "questdb",
    "oceanbase-oracle",
    "gbase",
    "access",
    "h2",
    "informix",
    "sundb",
    "oscar",
    "xugu",
    "iris",
];
/// `EMPTY_TABLE_COLUMN_TEMPLATE_DATA_TYPE`.
pub const EMPTY_TABLE_COLUMN_TEMPLATE_DATA_TYPE: &str = "<empty>";

// ---------------------------------------------------------------- the per-key rules

/// `normalizeEditorSettings(stored)[key]` for a Navigation or Data key; `None` for other keys.
pub fn value(stored: &Map<String, Value>, key: &str) -> Option<Value> {
    let get = |k: &str| stored.get(k);
    let strict_true = |k: &str| Value::Bool(get(k) == Some(&Value::Bool(true)));
    let boolean = |k: &str| Value::Bool(bool_or_default(stored, k));
    let one_of = |k: &str, allowed: &[&str]| Value::String(enum_or_default(stored, k, allowed));
    let out = match key {
        // `settings.x ?? default`: any non-nullish value is kept as stored.
        "autoSelectActiveSidebarNode"
        | "updateNotificationsEnabled"
        | "sidebarShowTooltips"
        | "sidebarAllowHorizontalScroll"
        | "showColumnCommentsInHeader"
        | "showColumnTypesInHeader"
        | "colorizeDataGridCellTypes"
        | "showIndexIndicatorsInHeader"
        | "compactColumnHeaderActions"
        | "dataGridQuickEntry"
        | "infiniteScroll"
        | "flatteningMultiLineText"
        | "dataGridShowWhitespace"
        | "autoCalculateTotalRows" => nullish_or_default(stored, key),
        // `typeof x === "boolean" ? x : default`.
        "sidebarTableSearchEnabled"
        | "openDataTabsNextToActive"
        | "prefillNewQueryWithSelect"
        | "generateSqlQuoteIdentifiers"
        | "dataGridCellDetailButtonVisible"
        | "dataGridCrosshairHighlight"
        | "exportRowLimitEnabled"
        | "queryExportKeysetOptimizationEnabled" => boolean(key),
        // `x === true`.
        "generateSqlIncludeDatabaseName"
        | "formatSqlOnSqlFileSave"
        | "sidebarCopyTableNameIncludeSchema"
        | "dataGridShowTransposeFieldMetadata"
        | "defaultAutoKeepResults"
        | "dataGridAutoTransposeSingleRow" => strict_true(key),
        // `x !== false`.
        "queryResultMaxRowsEnabled" => Value::Bool(get(key) != Some(&Value::Bool(false))),
        "sidebarActivation" => one_of(key, &["single", "double"]),
        "sidebarObjectDisplay" => one_of(key, &["simple", "grouped"]),
        "routineSourceOpenMode" => one_of(key, &["query-tab", "dialog"]),
        "clickTableNavigationTarget" => one_of(key, &["data", "ddl"]),
        // `normalizeDataGridFilterEditorView`.
        "dataGridFilterEditorView" => one_of(key, &["conditions", "text"]),
        "multiStatementDefaultView" => one_of(key, &["result", "summary"]),
        // `normalizeCsvQuoteMode` (`lib/export/csvQuoteMode.ts`).
        "csvQuoteMode" => one_of(key, &["necessary"]),
        "sidebarBrowseObjectsOnDatabaseActivation" => match get(key) {
            Some(Value::Bool(flag)) => Value::Bool(*flag),
            // The legacy false value only disabled single-click browsing; double-click still browsed.
            _ if matches!(get("sidebarOpenDatabaseOnSingleClick"), Some(Value::Bool(_))) => Value::Bool(true),
            _ => default_of(key).clone(),
        },
        "openTabsRestoreMode" => Value::from(open_tabs_restore_mode(get(key), get("restoreOpenTabsOnLaunch"))),
        "disconnectTabHandlingMode" => {
            Value::from(disconnect_tab_handling_mode(get(key), get("closeQueryTabsOnDisconnect")))
        }
        "dataTabReuseMode" => Value::from(data_tab_reuse_mode(get(key), get("reuseDataTab"))),
        "sidebarObjectInfoMode" => Value::from(sidebar_object_info_mode(stored)),
        "sidebarIndent" => rounded_in(get(key), SIDEBAR_INDENT_MIN, SIDEBAR_INDENT_MAX, default_of(key)),
        "sidebarFontSize" => rounded_in(get(key), SIDEBAR_FONT_SIZE_MIN, SIDEBAR_FONT_SIZE_MAX, default_of(key)),
        "dataGridTextFilterPanelHeight" => {
            rounded_in(get(key), TEXT_FILTER_PANEL_HEIGHT_MIN, TEXT_FILTER_PANEL_HEIGHT_MAX, default_of(key))
        }
        "sidebarHiddenTablePrefixes" => strings(hidden_table_prefixes(get(key))),
        "sidebarCopyTableNameSeparator" => Value::from(copy_table_name_separator(get(key))),
        "toolbarItems" => Value::Object(normalize_toolbar_items(get(key))),
        "dataGridTypeColorSchemes" => Value::Array(type_color_schemes(get(key))),
        "activeDataGridTypeColorSchemeId" => {
            Value::from(active_type_color_scheme_id(&type_color_schemes(get("dataGridTypeColorSchemes")), get(key)))
        }
        "dataGridKeepFilterEditorExpanded" => match get(key) {
            Some(Value::Bool(flag)) => Value::Bool(*flag),
            // Present but not a boolean: false; absent: the legacy inverse flag.
            Some(_) => Value::Bool(false),
            None => Value::Bool(get("dataGridAutoHideFilterBuilder") == Some(&Value::Bool(false))),
        },
        // `normalizeResultPageSize` (`Number(undefined)` is NaN: missing falls back too), with the
        // owner fallback 200 (2026-11-18).
        "pageSize" | "tableOpenPageSize" => {
            number_value(normalize_page_size_setting(get(key).unwrap_or(&Value::Null)) as f64)
        }
        "queryResultMaxRows" => match get(key) {
            None => default_of(key).clone(),
            Some(value) => number_value(normalize_query_result_max_rows(value) as f64),
        },
        "regexMaxMatchCount" => ranged(get(key), 100., 10000., default_of(key)),
        "exportBatchSize" => ranged(get(key), 100., 100000., default_of(key)),
        "exportRowLimit" => ranged(get(key), 100., 2147483647., default_of(key)),
        "tableColumnTemplateFields" => strings(table_column_template_fields(get(key))),
        "redisKeyTemplates" => strings(redis_key_templates(get(key))),
        "globalDateTimeDisplayFormat" | "globalDateTimeExportFormat" | "globalDateTimeImportFormat" => {
            Value::from(global_date_time_pattern(get(key)))
        }
        _ => return None,
    };
    Some(out)
}

fn strings(items: Vec<String>) -> Value {
    Value::Array(items.into_iter().map(Value::String).collect())
}

/// `typeof x === "number" && Number.isFinite(x) ? clamp(min, max, Math.round(x)) : default`.
fn rounded_in(value: Option<&Value>, min: f64, max: f64, default: &Value) -> Value {
    match value.and_then(Value::as_f64) {
        Some(v) if v.is_finite() => number_value(js_round(v).clamp(min, max)),
        _ => default.clone(),
    }
}

/// `typeof x === "number" && x >= min && x <= max ? Math.round(x) : default`.
fn ranged(value: Option<&Value>, min: f64, max: f64, default: &Value) -> Value {
    match value.and_then(Value::as_f64) {
        Some(v) if (min..=max).contains(&v) => number_value(js_round(v)),
        _ => default.clone(),
    }
}

/// `normalizeOpenTabsRestoreMode` (`settingsStore.ts:1282`).
pub fn open_tabs_restore_mode(value: Option<&Value>, legacy: Option<&Value>) -> &'static str {
    match value.and_then(Value::as_str) {
        Some("all") => "all",
        Some("pinned") => "pinned",
        Some("none") => "none",
        _ => match legacy {
            Some(Value::Bool(true)) => "all",
            Some(Value::Bool(false)) => "none",
            _ => "all",
        },
    }
}

/// `normalizeDisconnectTabHandlingMode` (`settingsStore.ts:1262`).
pub fn disconnect_tab_handling_mode(value: Option<&Value>, legacy: Option<&Value>) -> &'static str {
    match value.and_then(Value::as_str) {
        Some("close-tabs") => "close-tabs",
        Some("keep-tabs-clear-results" | "clear-state") => "keep-tabs-clear-results",
        Some("keep-tabs-keep-results" | "keep-tabs") => "keep-tabs-keep-results",
        _ => match legacy {
            Some(Value::Bool(true)) => "close-tabs",
            Some(Value::Bool(false)) => "keep-tabs-clear-results",
            _ => "close-tabs",
        },
    }
}

/// `normalizeDataTabReuseMode` (`lib/tabs/dataTabReuseMode.ts:9`).
pub fn data_tab_reuse_mode(value: Option<&Value>, legacy: Option<&Value>) -> &'static str {
    match value.and_then(Value::as_str) {
        Some("always-new") => "always-new",
        Some("same-table") => "same-table",
        Some("active-tab") => "active-tab",
        _ => match legacy {
            Some(Value::Bool(false)) => "always-new",
            _ => "same-table",
        },
    }
}

/// `normalizeSidebarObjectInfoMode` (`settingsStore.ts:1296`) with its three legacy keys.
pub fn sidebar_object_info_mode(stored: &Map<String, Value>) -> &'static str {
    let layout = stored.get("sidebarTableCommentLayout").and_then(Value::as_str);
    match stored.get("sidebarObjectInfoMode").and_then(Value::as_str) {
        Some("comment-inline") => "comment-inline",
        Some("comment-aligned") => "comment-aligned",
        Some("comment-right") => "comment-right",
        Some("size") => "size",
        Some("hidden") => "hidden",
        _ if layout == Some("hidden") || stored.get("sidebarHideTableComments") == Some(&Value::Bool(true)) => "hidden",
        _ if stored.get("sidebarShowDatabaseSizes") == Some(&Value::Bool(true)) => "size",
        _ if layout == Some("aligned") => "comment-aligned",
        _ => "comment-inline",
    }
}

/// `normalizeSidebarCopyTableNameSeparator` (`lib/sidebar/sidebarTableNameCopy.ts:75`). Vue tests
/// `value in COLUMN_NAME_COPY_SEPARATOR_VALUES`, so inherited names such as `"toString"` would also
/// pass there; no stored value carries one.
pub fn copy_table_name_separator(value: Option<&Value>) -> &'static str {
    match value.and_then(Value::as_str) {
        Some(option) => COPY_SEPARATOR_OPTIONS.into_iter().find(|o| *o == option).unwrap_or("comma"),
        None => "comma",
    }
}

/// The raw lines of a textarea-or-array setting: a string splits on `/\r?\n/`, an array keeps its
/// strings, anything else is empty.
fn raw_lines(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(text)) => {
            text.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line).to_string()).collect()
        }
        Some(Value::Array(items)) => items.iter().filter_map(|item| item.as_str().map(str::to_string)).collect(),
        _ => Vec::new(),
    }
}

/// Trimmed, non-empty, first occurrence kept.
fn unique_trimmed(lines: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in lines {
        let item = js_trim(&line);
        if !item.is_empty() && !out.iter().any(|seen| seen == item) {
            out.push(item.to_string());
        }
    }
    out
}

/// `normalizeSidebarHiddenTablePrefixes` (`lib/sidebar/sidebarTableNameDisplay.ts:1`): longest
/// first (UTF-16 length, stable sort).
pub fn hidden_table_prefixes(value: Option<&Value>) -> Vec<String> {
    let mut prefixes = unique_trimmed(raw_lines(value));
    prefixes.sort_by_key(|prefix| std::cmp::Reverse(prefix.encode_utf16().count()));
    prefixes
}

/// `normalizeRedisKeyTemplates` (`lib/redis/redisKeyTemplates.ts:6`).
pub fn redis_key_templates(value: Option<&Value>) -> Vec<String> {
    unique_trimmed(raw_lines(value))
}

/// `normalizeGlobalDateTimePattern` (`lib/dataGrid/columnFormatter.ts:339`): a string, trimmed and
/// cut to 100 UTF-16 units; else `""`.
pub fn global_date_time_pattern(value: Option<&Value>) -> String {
    let Some(text) = value.and_then(Value::as_str) else { return String::new() };
    let mut units = 0;
    js_trim(text)
        .chars()
        .take_while(|ch| {
            units += ch.len_utf16();
            units <= 100
        })
        .collect()
}

/// `DateTimePatterns` (`lib/dataGrid/columnFormatter.ts:15`): the presets of the three global
/// date-time format comboboxes (the settings page prepends the empty "raw" / "auto" option).
pub const DATE_TIME_PATTERNS: [&str; 14] = [
    "YYYY-MM-DD",
    "YYYY/MM/DD",
    "YYYY/M/D",
    "HH:mm:ss",
    "HH:mm:ss.SSS",
    "YYYY-MM-DD HH:mm:ss",
    "YYYY-MM-DD HH:mm:ss.SSS",
    "YYYY/MM/DD HH:mm:ss",
    "YYYY/MM/DD HH:mm:ss.SSS",
    "YYYY/M/D HH:mm:ss",
    "YYYY-MM-DDTHH:mm:ssZ",
    "YYYY-MM-DDTHH:mm:ss.SSSZ",
    "YYYY/MM/DDTHH:mm:ssZ",
    "YYYY/MM/DDTHH:mm:ss.SSSZ",
];

/// `normalizeSupportedDateTimePattern` (`lib/dataGrid/columnFormatter.ts:95`): the trimmed pattern
/// when every letter belongs to a supported token (or a `[literal]`), else `""`.
pub fn normalize_supported_date_time_pattern(value: &str) -> String {
    const TOKENS: [&str; 14] = ["YYYY", "SSS", "ZZ", "MM", "DD", "HH", "mm", "ss", "M", "D", "H", "m", "s", "Z"];
    let pattern = js_trim(value);
    if pattern.is_empty() || pattern.encode_utf16().count() > 100 || pattern.contains('%') {
        return String::new();
    }
    let mut rest = pattern;
    while let Some(first) = rest.chars().next() {
        if rest.starts_with('[') {
            match rest.find(']') {
                Some(close) => rest = &rest[close + 1..],
                None => return String::new(),
            }
        } else if let Some(token) = TOKENS.iter().find(|token| rest.starts_with(**token)) {
            rest = &rest[token.len()..];
        } else if first.is_ascii_alphabetic() {
            return String::new();
        } else {
            rest = &rest[first.len_utf8()..];
        }
    }
    pattern.to_string()
}

/// `normalizeDataGridTypeColors(value)` over the light defaults.
fn type_colors(value: Option<&Value>) -> Map<String, Value> {
    let source = value.and_then(Value::as_object);
    TYPE_COLOR_KEYS
        .iter()
        .zip(DEFAULT_TYPE_COLORS_LIGHT)
        .map(|(key, fallback)| {
            let candidate = source.and_then(|s| s.get(*key)).and_then(Value::as_str).filter(|c| is_hex_color(c));
            (key.to_string(), Value::from(candidate.unwrap_or(fallback)))
        })
        .collect()
}

/// `HEX_COLOR_RE` (`/^#[0-9a-fA-F]{6}$/`).
pub fn is_hex_color(text: &str) -> bool {
    text.len() == 7 && text.starts_with('#') && text[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

/// `normalizeDataGridTypeColorSchemes` (`lib/dataGrid/dataGridTypeColorScheme.ts:94`).
pub fn type_color_schemes(value: Option<&Value>) -> Vec<Value> {
    let Some(Value::Array(entries)) = value else { return Vec::new() };
    let mut seen: Vec<&str> = Vec::new();
    let mut out = Vec::new();
    for entry in entries.iter().filter_map(Value::as_object) {
        let Some(id) = entry.get("id").and_then(Value::as_str) else { continue };
        if js_trim(id).is_empty() || id == TYPE_COLOR_SCHEME_AUTO_ID || seen.contains(&id) {
            continue;
        }
        seen.push(id);
        let name = match entry.get("name").and_then(Value::as_str) {
            Some(name) if !js_trim(name).is_empty() => name,
            _ => id,
        };
        let mut scheme = Map::new();
        scheme.insert("id".into(), Value::from(id));
        scheme.insert("name".into(), Value::from(name));
        scheme.insert("colors".into(), Value::Object(type_colors(entry.get("colors"))));
        out.push(Value::Object(scheme));
    }
    out
}

/// `normalizeActiveDataGridTypeColorSchemeId` (`dataGridTypeColorScheme.ts:118`).
pub fn active_type_color_scheme_id(schemes: &[Value], active: Option<&Value>) -> String {
    match active.and_then(Value::as_str) {
        Some(id) if schemes.iter().any(|s| s.get("id").and_then(Value::as_str) == Some(id)) => id.to_string(),
        _ => TYPE_COLOR_SCHEME_AUTO_ID.to_string(),
    }
}

// ---------------------------------------------------------------- column templates

/// `TableColumnTemplateField` (`lib/table/tableColumnTemplates.ts:12`). `data_types` keeps JS object
/// insertion order.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TableColumnTemplateField {
    pub name: String,
    pub data_types: Vec<(String, String)>,
    pub default_value: Option<String>,
    pub is_nullable: Option<bool>,
    pub comment: Option<String>,
}

/// `parseBooleanConfigValue`.
fn parse_boolean_config_value(value: &str) -> Option<bool> {
    match js_trim(value).to_lowercase().as_str() {
        "true" | "yes" | "1" => Some(true),
        "false" | "no" | "0" => Some(false),
        _ => None,
    }
}

/// `parseTableColumnTemplateField`: `name | <db>:<type> | required:false | default:… | comment:…`.
pub fn parse_table_column_template_field(line: &str) -> TableColumnTemplateField {
    let mut parts = line.split('|').map(js_trim);
    let mut field = TableColumnTemplateField { name: parts.next().unwrap_or("").to_string(), ..Default::default() };
    for part in parts {
        // `indexOf(":") <= 0`: no separator, or an empty key.
        let Some(separator) = part.find(':').filter(|index| *index > 0) else { continue };
        let key = js_trim(&part[..separator]).to_lowercase();
        let data_type = js_trim(&part[separator + 1..]);
        if data_type.is_empty() {
            continue;
        }
        match key.as_str() {
            "nullable" => field.is_nullable = parse_boolean_config_value(data_type),
            "required" => field.is_nullable = parse_boolean_config_value(data_type).map(|required| !required),
            "default" | "defaultvalue" | "default_value" => field.default_value = Some(data_type.to_string()),
            "comment" | "description" => field.comment = Some(data_type.to_string()),
            db if TABLE_COLUMN_TEMPLATE_DATABASE_TYPES.contains(&db) => {
                match field.data_types.iter_mut().find(|(k, _)| k == db) {
                    Some(entry) => entry.1 = data_type.to_string(),
                    None => field.data_types.push((db.to_string(), data_type.to_string())),
                }
            }
            _ => {}
        }
    }
    field
}

/// `mergeTableColumnTemplateFields`: case-insensitive by name; the first field wins its props, a
/// later one fills an empty default or comment and adds database types the first lacks.
pub fn merge_table_column_template_fields(fields: Vec<TableColumnTemplateField>) -> Vec<TableColumnTemplateField> {
    let mut out: Vec<(String, TableColumnTemplateField)> = Vec::new();
    for field in fields {
        let name = js_trim(&field.name).to_string();
        if name.is_empty() {
            continue;
        }
        let key = name.to_lowercase();
        match out.iter_mut().find(|(k, _)| *k == key) {
            None => out.push((key, TableColumnTemplateField { name, ..field })),
            Some((_, existing)) => {
                if existing.default_value.as_deref().unwrap_or("").is_empty()
                    && field.default_value.as_deref().is_some_and(|v| !v.is_empty())
                {
                    existing.default_value = field.default_value;
                }
                if existing.comment.as_deref().unwrap_or("").is_empty()
                    && field.comment.as_deref().is_some_and(|v| !v.is_empty())
                {
                    existing.comment = field.comment;
                }
                for (db, data_type) in field.data_types {
                    if !existing.data_types.iter().any(|(k, _)| *k == db) {
                        existing.data_types.push((db, data_type));
                    }
                }
            }
        }
    }
    out.into_iter().map(|(_, field)| field).collect()
}

/// `serializeTableColumnTemplateField`.
pub fn serialize_table_column_template_field(field: &TableColumnTemplateField) -> String {
    let mut parts = vec![field.name.clone()];
    parts.extend(field.data_types.iter().filter(|(_, t)| !t.is_empty()).map(|(db, t)| format!("{db}:{t}")));
    if field.is_nullable == Some(true) {
        parts.push("required:false".into());
    }
    if let Some(default) = field.default_value.as_deref().filter(|v| !v.is_empty()) {
        parts.push(format!("default:{default}"));
    }
    if let Some(comment) = field.comment.as_deref().filter(|v| !v.is_empty()) {
        parts.push(format!("comment:{comment}"));
    }
    parts.join(" | ")
}

/// `parseTableColumnTemplateFieldLines`: string items only, skipping blank lines and lines whose
/// name part is blank, then merged.
pub fn parse_table_column_template_fields(items: &[Value]) -> Vec<TableColumnTemplateField> {
    let parsed = items
        .iter()
        .filter_map(Value::as_str)
        .map(js_trim)
        .filter(|line| !line.is_empty() && !js_trim(line.split('|').next().unwrap_or("")).is_empty())
        .map(parse_table_column_template_field)
        .collect();
    merge_table_column_template_fields(parsed)
}

/// `normalizeTableColumnTemplateFields` (`lib/table/tableColumnTemplates.ts:33`).
pub fn table_column_template_fields(value: Option<&Value>) -> Vec<String> {
    let Some(Value::Array(items)) = value else { return Vec::new() };
    parse_table_column_template_fields(items).iter().map(serialize_table_column_template_field).collect()
}

// ---------------------------------------------------------------- other draft normalizers

/// `normalizeBackgroundImageSettings` (`lib/app/appBackgroundImage.ts:50`).
pub fn background_image(value: Option<&Value>) -> Value {
    let source = value.and_then(Value::as_object);
    let field = |k: &str| source.and_then(|s| s.get(k));
    let text = |k: &str| match field(k).and_then(Value::as_str).map(js_trim) {
        Some(t) if !t.is_empty() => Value::from(t),
        _ => Value::Null,
    };
    let clamp = |k: &str, min: f64, max: f64, fallback: f64| match field(k).and_then(Value::as_f64) {
        Some(v) if v.is_finite() => Value::from(v.clamp(min, max)),
        _ => Value::from(fallback),
    };
    let mode = match field("displayMode").and_then(Value::as_str) {
        Some(m @ ("fill" | "fit" | "stretch" | "center" | "tile")) => m,
        _ => "fill",
    };
    serde_json::json!({
        "filePath": text("filePath"),
        "fileName": text("fileName"),
        "opacity": clamp("opacity", 0.05, 1., 0.8),
        "blur": clamp("blur", 0., 20., 0.),
        "displayMode": mode,
    })
}

/// `normalizeDuckDbWorkerMaxProcesses` (`settingsStore.ts:223`).
pub fn duckdb_worker_max_processes(value: &Value) -> usize {
    match value.as_f64() {
        Some(v) if v.is_finite() => {
            js_round(v).clamp(DUCKDB_WORKER_MAX_PROCESSES_MIN, DUCKDB_WORKER_MAX_PROCESSES_MAX) as usize
        }
        _ => 4,
    }
}

/// `normalizeMetadataCacheMemoryMb` (`lib/metadata/metadataRuntimeCache.ts:159`): rounded; above the
/// hard maximum gives the default (64); below the minimum gives the minimum.
pub fn metadata_cache_memory_mb(value: &Value) -> usize {
    match value.as_f64() {
        Some(v) if v.is_finite() => {
            let rounded = js_round(v);
            if rounded > METADATA_CACHE_HARD_MAX_MEMORY_MB {
                64
            } else {
                rounded.max(METADATA_CACHE_MIN_MEMORY_MB) as usize
            }
        }
        _ => 64,
    }
}

/// `Number(x)` for the draft comparisons that go through it.
pub fn js_number_of(value: &Value) -> Option<f64> {
    js_number(value)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn norm(stored: Value, key: &str) -> Value {
        value(stored.as_object().unwrap(), key).unwrap()
    }

    #[test]
    fn every_listed_key_is_normalized_and_has_a_default() {
        for key in NAVIGATION_KEYS.iter().chain(DATA_KEYS.iter()) {
            assert!(value(&Map::new(), key).is_some(), "{key}");
            assert!(super::super::editor::editor_defaults().contains_key(*key), "{key} has no Vue default");
        }
        assert!(value(&Map::new(), "fontSize").is_none());
    }

    #[test]
    fn legacy_keys_follow_vue() {
        assert_eq!(
            norm(json!({ "closeQueryTabsOnDisconnect": false }), "disconnectTabHandlingMode"),
            json!("keep-tabs-clear-results")
        );
        assert_eq!(
            norm(json!({ "disconnectTabHandlingMode": "keep-tabs" }), "disconnectTabHandlingMode"),
            json!("keep-tabs-keep-results")
        );
        assert_eq!(norm(json!({ "restoreOpenTabsOnLaunch": false }), "openTabsRestoreMode"), json!("none"));
        assert_eq!(norm(json!({ "reuseDataTab": false }), "dataTabReuseMode"), json!("always-new"));
        assert_eq!(norm(json!({ "sidebarHideTableComments": true }), "sidebarObjectInfoMode"), json!("hidden"));
        assert_eq!(norm(json!({ "sidebarShowDatabaseSizes": true }), "sidebarObjectInfoMode"), json!("size"));
        assert_eq!(
            norm(json!({ "sidebarTableCommentLayout": "aligned" }), "sidebarObjectInfoMode"),
            json!("comment-aligned")
        );
        assert_eq!(
            norm(json!({ "sidebarOpenDatabaseOnSingleClick": false }), "sidebarBrowseObjectsOnDatabaseActivation"),
            json!(true)
        );
        assert_eq!(
            norm(json!({ "dataGridAutoHideFilterBuilder": false }), "dataGridKeepFilterEditorExpanded"),
            json!(true)
        );
        assert_eq!(
            norm(
                json!({ "dataGridKeepFilterEditorExpanded": null, "dataGridAutoHideFilterBuilder": false }),
                "dataGridKeepFilterEditorExpanded"
            ),
            json!(false)
        );
    }

    #[test]
    fn lines_and_templates() {
        assert_eq!(hidden_table_prefixes(Some(&json!("t_\r\ntmp_\n t_ \n"))), vec!["tmp_", "t_"]);
        assert_eq!(redis_key_templates(Some(&json!(["b:*", 1, " a:* ", "b:*"]))), vec!["b:*", "a:*"]);
        let fields = json!([
            "created_at | mysql:datetime | postgres:timestamptz | default:CURRENT_TIMESTAMP | comment:Created",
            "Created_At | sqlite:text | comment:Other",
            "id | required:no | nope:1",
            " | mysql:int",
        ]);
        assert_eq!(
            table_column_template_fields(Some(&fields)),
            vec![
                "created_at | mysql:datetime | postgres:timestamptz | sqlite:text | default:CURRENT_TIMESTAMP | comment:Created",
                "id | required:false",
            ]
        );
        assert_eq!(global_date_time_pattern(Some(&json!("  YYYY  "))), "YYYY");
        assert_eq!(global_date_time_pattern(Some(&json!(5))), "");
    }

    #[test]
    fn type_color_schemes_drop_unusable_entries() {
        let schemes = type_color_schemes(Some(&json!([
            { "id": "a", "name": " ", "colors": { "integer": "#000000", "string": "red" } },
            { "id": "a", "name": "dup" },
            { "id": "auto" },
            { "id": "  " },
            "x",
        ])));
        assert_eq!(schemes.len(), 1);
        assert_eq!(schemes[0]["name"], json!("a"));
        assert_eq!(schemes[0]["colors"]["integer"], json!("#000000"));
        assert_eq!(schemes[0]["colors"]["string"], json!("#166534"));
        assert_eq!(active_type_color_scheme_id(&schemes, Some(&json!("a"))), "a");
        assert_eq!(active_type_color_scheme_id(&schemes, Some(&json!("b"))), "auto");
    }
}
