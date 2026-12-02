//! The editor settings the result grid reads, normalized the way Vue's
//! `normalizeEditorSettings` does (`stores/settingsStore.ts:1399-1530`; defaults
//! `:1036-1090`, exported to `settings-defaults.json`).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

use dbx_core::storage::Storage;
use gpui_kit::{App, BorrowAppContext as _, Rgba};
use serde_json::{json, Map, Value};

use crate::services::{self, Services};
use crate::settings::editor::EditorSettingsView;

use super::type_kind::TypeKind;

/// `columnWidthDensity` (`COLUMN_WIDTH_DENSITIES`, settingsStore.ts:636).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Density {
    Compact,
    Standard,
    Comfortable,
}

impl Density {
    pub const ALL: [Density; 3] = [Density::Compact, Density::Standard, Density::Comfortable];

    pub fn as_str(self) -> &'static str {
        match self {
            Density::Compact => "compact",
            Density::Standard => "standard",
            Density::Comfortable => "comfortable",
        }
    }

    pub fn parse(value: &str) -> Option<Density> {
        Density::ALL.into_iter().find(|density| density.as_str() == value)
    }
}

/// `dataGridSearchMode` (`DATA_GRID_SEARCH_MODES`, settingsStore.ts:654).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchMode {
    Filter,
    Highlight,
}

/// The palette an active custom type-colour scheme forces onto both appearances
/// (`resolveActiveDataGridTypeColors`, `dataGridTypeColorScheme.ts:127-132`), in
/// `TypeKind` order without `Unknown`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TypeColorOverride {
    pub colors: [Rgba; 9],
}

impl TypeColorOverride {
    /// The scheme colour for `kind`; `None` for `Unknown` (it stays on the foreground).
    pub fn color(&self, kind: TypeKind) -> Option<Rgba> {
        (kind != TypeKind::Unknown).then(|| self.colors[kind as usize])
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GridSettings {
    /// `showColumnTypesInHeader`
    pub show_types: bool,
    /// `showColumnCommentsInHeader`
    pub show_comments: bool,
    /// `showIndexIndicatorsInHeader`
    pub show_index_icons: bool,
    /// `compactColumnHeaderActions`
    pub compact_header_actions: bool,
    /// `columnWidthDensity`
    pub density: Density,
    /// `numericColumnRightAlign`
    pub numeric_right_align: bool,
    /// `tableFontFamily`; `None` is the Vue default stack (`DEFAULT_DATA_GRID_FONT_FAMILY`).
    pub font_family: Option<String>,
    /// `tableFontSize` (8..=16, default 13).
    pub font_size: f32,
    /// `colorizeDataGridCellTypes`
    pub colorize_types: bool,
    /// `dataGridTypeColorSchemes` + `activeDataGridTypeColorSchemeId`; `None` follows the theme.
    pub type_colors: Option<TypeColorOverride>,
    /// `dataGridBooleanDisplayMode === "checkbox"`
    pub boolean_checkbox: bool,
    /// `dataGridCrosshairHighlight`
    pub crosshair: bool,
    /// `dataGridRenderMode`: "canvas" or "dom".
    pub render_mode: String,
    /// `dataGridSearchMode`
    pub search_mode: SearchMode,
    /// `dataGridCopyExtractor` (`normalizeDataGridCopyPreference`).
    pub copy_preference: String,
    /// `dataGridExtractorOptions`, normalized (`normalizeDataGridExtractorOptions`).
    pub extractor_options: Value,
    /// `dataGridHideNullColumns`
    pub hide_null_columns: bool,
    /// `dataGridCellDetailButtonVisible`
    pub cell_detail_button: bool,
    /// `pageSize` (`normalizeResultPageSize`).
    pub page_size: usize,
    /// `autoCalculateTotalRows`
    pub auto_count_total: bool,
    /// `infiniteScroll`
    pub infinite_scroll: bool,
    /// `resultRunDisplayMode`: "tabs" or "list". Not in the brief's field list; Vue reads it
    /// with the other display settings.
    pub result_run_display_mode: String,
}

const DENSITIES: &[&str] = &["compact", "standard", "comfortable"];
const RENDER_MODES: &[&str] = &["dom", "canvas"];
const SEARCH_MODES: &[&str] = &["filter", "highlight"];
const RESULT_RUN_DISPLAY_MODES: &[&str] = &["tabs", "list"];
/// `DATA_GRID_DEFAULT_COPY_PREFERENCES` (`dataGridCopyExtractor.ts:10-29`).
pub(crate) const COPY_PREFERENCES: &[&str] = &[
    "smart",
    "tsv",
    "tsv-with-headers",
    "csv",
    "csv-with-headers",
    "pipe-separated",
    "dsv",
    "json",
    "json-lines",
    "one-row",
    "sql-in-list",
    "sql-inserts",
    "sql-updates",
    "where-clause",
    "markdown",
    "html",
    "xml",
    "pretty",
];
/// `DATA_GRID_EXTRACTOR_OPTIONS_MIGRATION_VERSION`.
const EXTRACTOR_OPTIONS_MIGRATION_VERSION: f64 = 1.0;
const TYPE_COLOR_SCHEME_AUTO_ID: &str = "auto";

impl GridSettings {
    pub fn from_view(view: &EditorSettingsView) -> Self {
        let family = view.font_family_or_default("tableFontFamily");
        let default_family = crate::settings::editor::editor_defaults()
            .get("tableFontFamily")
            .and_then(Value::as_str)
            .unwrap_or_default();
        Self {
            show_types: view.flag_or_default("showColumnTypesInHeader"),
            show_comments: view.flag_or_default("showColumnCommentsInHeader"),
            show_index_icons: view.flag_or_default("showIndexIndicatorsInHeader"),
            compact_header_actions: view.flag_or_default("compactColumnHeaderActions"),
            density: Density::parse(&view.enum_or_default("columnWidthDensity", DENSITIES))
                .unwrap_or(Density::Standard),
            numeric_right_align: view.bool_or_default("numericColumnRightAlign"),
            font_family: (family != default_family).then_some(family),
            font_size: view.table_font_size(),
            colorize_types: view.flag_or_default("colorizeDataGridCellTypes"),
            type_colors: type_color_override(
                view.get("dataGridTypeColorSchemes"),
                view.get("activeDataGridTypeColorSchemeId"),
            ),
            boolean_checkbox: view.get("dataGridBooleanDisplayMode").and_then(Value::as_str) == Some("checkbox"),
            crosshair: view.bool_or_default("dataGridCrosshairHighlight"),
            render_mode: view.enum_or_default("dataGridRenderMode", RENDER_MODES),
            search_mode: if view.enum_or_default("dataGridSearchMode", SEARCH_MODES) == "highlight" {
                SearchMode::Highlight
            } else {
                SearchMode::Filter
            },
            copy_preference: match view.get("dataGridCopyExtractor").and_then(Value::as_str) {
                Some(preference) if COPY_PREFERENCES.contains(&preference) => preference.to_string(),
                _ => "smart".to_string(),
            },
            extractor_options: extractor_options(view),
            hide_null_columns: view.strict_true("dataGridHideNullColumns"),
            cell_detail_button: view.bool_or_default("dataGridCellDetailButtonVisible"),
            page_size: view.result_page_size("pageSize"),
            auto_count_total: view.flag_or_default("autoCalculateTotalRows"),
            infinite_scroll: view.flag_or_default("infiniteScroll"),
            result_run_display_mode: view.enum_or_default("resultRunDisplayMode", RESULT_RUN_DISPLAY_MODES),
        }
    }
}

/// `#rrggbb` (`HEX_COLOR_RE`).
fn hex_color(value: &Value) -> Option<u32> {
    let hex = value.as_str()?.strip_prefix('#')?;
    (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| u32::from_str_radix(hex, 16).ok())?
}

/// `DEFAULT_DATA_GRID_TYPE_COLORS_LIGHT`, the fallback of `normalizeDataGridTypeColors`.
const DEFAULT_TYPE_COLORS_LIGHT: [u32; 9] =
    [0x1d4ed8, 0x0e7490, 0x166534, 0xc2410c, 0x7e22ce, 0xbe185d, 0x92400e, 0xb91c1c, 0x047857];

/// `normalizeDataGridTypeColorSchemes` + `normalizeActiveDataGridTypeColorSchemeId` +
/// `resolveActiveDataGridTypeColors` (`dataGridTypeColorScheme.ts:94-132`).
fn type_color_override(schemes: Option<&Value>, active: Option<&Value>) -> Option<TypeColorOverride> {
    let active = active?.as_str()?;
    if active == TYPE_COLOR_SCHEME_AUTO_ID {
        return None;
    }
    let mut seen = std::collections::HashSet::new();
    for entry in schemes?.as_array()? {
        let Some(entry) = entry.as_object() else { continue };
        let Some(id) = entry.get("id").and_then(Value::as_str) else { continue };
        // The auto id is reserved and duplicates are dropped; the first scheme with an id wins.
        if id.trim().is_empty() || id == TYPE_COLOR_SCHEME_AUTO_ID || !seen.insert(id) {
            continue;
        }
        if id != active {
            continue;
        }
        let colors = entry.get("colors").and_then(Value::as_object);
        let mut out = [Rgba::default(); 9];
        let kinds = TypeKind::ALL.into_iter().filter(|kind| *kind != TypeKind::Unknown);
        for (slot, kind) in out.iter_mut().zip(kinds) {
            let index = kind as usize;
            let hex = colors.and_then(|c| c.get(kind.as_str())).and_then(hex_color);
            *slot = gpui_kit::rgb(hex.unwrap_or(DEFAULT_TYPE_COLORS_LIGHT[index]));
        }
        return Some(TypeColorOverride { colors: out });
    }
    None
}

/// `normalizeDataGridExtractorOptions` (`dataGridCopyExtractor.ts:159-187`) plus the load-time
/// migration (`settingsStore.ts:1404-1407`): a record saved before migration version 1 with
/// `dsv.nullText === "NULL"` reads as `""`.
fn extractor_options(view: &EditorSettingsView) -> Value {
    let source = view.get("dataGridExtractorOptions").and_then(Value::as_object);
    let section = |name: &str| source.and_then(|s| s.get(name)).and_then(Value::as_object);
    let empty = Map::new();
    let dsv = section("dsv").unwrap_or(&empty);
    let sql = section("sql").unwrap_or(&empty);
    let json_opts = section("json").unwrap_or(&empty);
    let code_points = |s: &str| s.chars().count();
    let separator = |value: Option<&Value>, fallback: &str| match value.and_then(Value::as_str) {
        Some(s) if (1..=8).contains(&code_points(s)) => s.to_string(),
        _ => fallback.to_string(),
    };
    let is_true = |map: &Map<String, Value>, key: &str| map.get(key) == Some(&Value::Bool(true));
    let not_false = |map: &Map<String, Value>, key: &str| map.get(key) != Some(&Value::Bool(false));
    let mut null_text = match dsv.get("nullText").and_then(Value::as_str) {
        Some(s) if code_points(s) <= 64 => s.to_string(),
        _ => String::new(),
    };
    let migration = view.raw().get("dataGridExtractorOptionsMigrationVersion").and_then(Value::as_f64);
    let legacy = migration.is_none_or(|version| version < EXTRACTOR_OPTIONS_MIGRATION_VERSION);
    if legacy && null_text == "NULL" {
        null_text = String::new();
    }
    let quote = match dsv.get("quote").and_then(Value::as_str) {
        Some(s) if code_points(s) == 1 => s.to_string(),
        _ => "\"".to_string(),
    };
    let quote_policy = match dsv.get("quotePolicy").and_then(Value::as_str) {
        Some(policy @ ("always" | "never")) => policy,
        _ => "minimal",
    };
    json!({
        "dsv": {
            "columnSeparator": separator(dsv.get("columnSeparator"), ","),
            "rowSeparator": separator(dsv.get("rowSeparator"), "\n"),
            "nullText": null_text,
            "quote": quote,
            "quotePolicy": quote_policy,
            "includeColumnHeader": is_true(dsv, "includeColumnHeader"),
            "includeRowHeader": is_true(dsv, "includeRowHeader"),
        },
        "sql": {
            "skipComputedColumns": not_false(sql, "skipComputedColumns"),
            "skipGeneratedColumns": not_false(sql, "skipGeneratedColumns"),
            "insertMode": if sql.get("insertMode").and_then(Value::as_str) == Some("row-by-row") { "row-by-row" } else { "merged" },
            "excludePrimaryKeysFromInsert": is_true(sql, "excludePrimaryKeysFromInsert"),
        },
        "json": {
            "pretty": not_false(json_opts, "pretty"),
            "camelCaseFieldNames": is_true(json_opts, "camelCaseFieldNames"),
        },
    })
}

/// `settingsStore.updateEditorSettings({ [key]: value })`: sets the field on the
/// `EditorSettingsView` global and saves the editor settings (as `tab_bar.rs:330-342`
/// does), except that the save runs on `services::runtime()` instead of blocking the UI
/// thread. Saves are ordered: an older snapshot never overwrites a newer one.
pub fn update_grid_setting(key: &'static str, value: Value, cx: &mut App) {
    if !cx.has_global::<EditorSettingsView>() {
        return;
    }
    cx.update_global::<EditorSettingsView, _>(|view, _| view.set_raw(key, value));
    let Some(storage) = cx.try_global::<Services>().map(|services| services.storage.clone()) else {
        return;
    };
    let view = cx.global::<EditorSettingsView>().clone();
    match services::runtime() {
        Ok(rt) => {
            rt.spawn(save_latest(view, storage));
        }
        Err(error) => eprintln!("DBX_GPUI grid-settings-save-error {error}"),
    }
}

static SAVE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

async fn save_latest(view: EditorSettingsView, storage: Storage) {
    if let Err(error) = save_editor_record_latest(view, storage).await {
        // Vue toasts the save error; toasts for settings saves are a later phase.
        eprintln!("DBX_GPUI grid-settings-save-error {error}");
    }
}

/// Saves the full editor-settings record, ordered with every other full-record save (grid, zoom,
/// wrench, Settings Apply, SQL shortcuts): a write that finishes after a newer one is dropped, as
/// Vue's `enqueueEditorSettingsAtomicMutation` serialises them (`settingsStore.ts:2377`).
pub(crate) async fn save_editor_record_latest(view: EditorSettingsView, storage: Storage) -> Result<(), String> {
    static SAVED_SEQUENCE: OnceLock<tokio::sync::Mutex<u64>> = OnceLock::new();
    let sequence = SAVE_SEQUENCE.fetch_add(1, Ordering::SeqCst) + 1;
    let mut saved = SAVED_SEQUENCE.get_or_init(|| tokio::sync::Mutex::new(0)).lock().await;
    if sequence <= *saved {
        return Ok(());
    }
    view.save_async(&storage).await?;
    *saved = sequence;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use gpui_kit::TestAppContext;
    use serde_json::json;

    use super::*;
    use crate::app_paths::AppPaths;
    use crate::settings::editor::Platform;

    fn view(stored: Value) -> EditorSettingsView {
        EditorSettingsView::from_stored(Some(&stored), Platform::Other)
    }

    #[test]
    fn grid_settings_defaults_match_vue() {
        let s = GridSettings::from_view(&EditorSettingsView::defaults());
        assert!(s.show_types && s.show_comments && s.show_index_icons && s.compact_header_actions);
        assert_eq!(s.density, Density::Standard);
        assert!(s.numeric_right_align);
        assert_eq!(s.font_family, None);
        assert_eq!(s.font_size, 13.0);
        assert!(!s.colorize_types);
        assert_eq!(s.type_colors, None);
        assert!(!s.boolean_checkbox);
        assert!(!s.crosshair);
        assert_eq!(s.render_mode, "canvas");
        assert_eq!(s.search_mode, SearchMode::Filter);
        assert_eq!(s.copy_preference, "smart");
        assert_eq!(
            s.extractor_options,
            json!({
                "dsv": { "columnSeparator": ",", "rowSeparator": "\n", "nullText": "", "quote": "\"",
                         "quotePolicy": "minimal", "includeColumnHeader": false, "includeRowHeader": false },
                "sql": { "skipComputedColumns": true, "skipGeneratedColumns": true, "insertMode": "merged",
                         "excludePrimaryKeysFromInsert": false },
                "json": { "pretty": true, "camelCaseFieldNames": false },
            })
        );
        // The exported Vue default normalizes to itself.
        assert_eq!(s.extractor_options, crate::settings::editor::editor_defaults()["dataGridExtractorOptions"]);
        assert!(!s.hide_null_columns);
        assert!(s.cell_detail_button);
        assert_eq!(s.page_size, 200);
        assert!(!s.auto_count_total);
        assert!(!s.infinite_scroll);
        assert_eq!(s.result_run_display_mode, "tabs");
    }

    #[test]
    fn stored_values_normalize_like_vue() {
        let s = GridSettings::from_view(&view(json!({
            "showColumnTypesInHeader": 0,
            "numericColumnRightAlign": "no",
            "dataGridHideNullColumns": 1,
            "columnWidthDensity": "Compact",
            "tableFontSize": 20.4,
            "tableFontFamily": "  Menlo  ",
            "dataGridBooleanDisplayMode": "checkbox",
            "dataGridCopyExtractor": "raw",
            "pageSize": "250.9",
            "dataGridSearchMode": "highlight",
        })));
        assert!(!s.show_types);
        assert!(s.numeric_right_align);
        assert!(!s.hide_null_columns);
        assert_eq!(s.density, Density::Standard);
        assert_eq!(s.font_size, 16.0);
        assert_eq!(s.font_family.as_deref(), Some("Menlo"));
        assert!(s.boolean_checkbox);
        // "raw" is an extractor id but not a copy preference.
        assert_eq!(s.copy_preference, "smart");
        assert_eq!(s.page_size, 250);
        assert_eq!(s.search_mode, SearchMode::Highlight);
        assert_eq!(GridSettings::from_view(&view(json!({ "tableFontSize": 3 }))).font_size, 8.0);
        assert_eq!(GridSettings::from_view(&view(json!({ "tableFontSize": "14" }))).font_size, 13.0);
        assert_eq!(GridSettings::from_view(&view(json!({ "pageSize": 0 }))).page_size, 200);
        assert_eq!(GridSettings::from_view(&view(json!({ "pageSize": 5_000_000 }))).page_size, 1_000_000);
    }

    #[test]
    fn active_type_color_scheme_overrides_the_palette() {
        let schemes = json!([
            { "id": "auto", "colors": { "integer": "#000001" } },
            { "id": "mine", "name": "", "colors": { "integer": "#010203", "string": "red" } },
            { "id": "mine", "colors": { "integer": "#ffffff" } },
        ]);
        let s = GridSettings::from_view(&view(json!({
            "dataGridTypeColorSchemes": schemes,
            "activeDataGridTypeColorSchemeId": "mine",
        })));
        let colors = s.type_colors.expect("override");
        assert_eq!(colors.color(TypeKind::Integer), Some(gpui_kit::rgb(0x010203)));
        // An invalid colour falls back to the light default.
        assert_eq!(colors.color(TypeKind::String), Some(gpui_kit::rgb(0x166534)));
        assert_eq!(colors.color(TypeKind::Unknown), None);
        for active in [json!("auto"), json!("missing"), json!(3)] {
            let s = GridSettings::from_view(&view(json!({
                "dataGridTypeColorSchemes": schemes,
                "activeDataGridTypeColorSchemeId": active,
            })));
            assert_eq!(s.type_colors, None);
        }
    }

    #[test]
    fn extractor_options_migrate_legacy_null_text() {
        let legacy = view(json!({ "dataGridExtractorOptions": { "dsv": { "nullText": "NULL", "quote": "ab" } } }));
        let options = GridSettings::from_view(&legacy).extractor_options;
        assert_eq!(options["dsv"]["nullText"], json!(""));
        assert_eq!(options["dsv"]["quote"], json!("\""));
        let current = view(json!({
            "dataGridExtractorOptionsMigrationVersion": 1,
            "dataGridExtractorOptions": { "dsv": { "nullText": "NULL" }, "sql": { "insertMode": "row-by-row" } },
        }));
        let options = GridSettings::from_view(&current).extractor_options;
        assert_eq!(options["dsv"]["nullText"], json!("NULL"));
        assert_eq!(options["sql"]["insertMode"], json!("row-by-row"));
    }

    #[gpui_kit::test]
    fn update_grid_setting_saves_and_round_trips(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let services = services::open(AppPaths::at(dir.path().join("data"))).expect("services");
        let storage = services.storage.clone();
        let rt = services::runtime().unwrap();
        cx.update(|cx| {
            cx.set_global(services);
            cx.set_global(EditorSettingsView::load(&storage, rt));
            update_grid_setting("columnWidthDensity", json!("compact"), cx);
            update_grid_setting("tableFontSize", json!(15), cx);
            assert_eq!(GridSettings::from_view(cx.global::<EditorSettingsView>()).density, Density::Compact);
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let reloaded = EditorSettingsView::load(&storage, rt);
            let settings = GridSettings::from_view(&reloaded);
            if settings.density == Density::Compact && settings.font_size == 15.0 {
                break;
            }
            assert!(Instant::now() < deadline, "grid settings were not saved");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
