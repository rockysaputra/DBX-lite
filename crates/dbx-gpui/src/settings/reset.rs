//! `resetDefaultsForTab` (`EditorSettingsDialog.vue:1661-1787`): what Reset Defaults puts in the
//! draft for each tab, in the dialog's order. Every entry names the dialog ref it assigns
//! (`edit<Name>.value = …`); `tests/settings_parity.rs` (`reset_lists_match_dialog_source`) checks
//! the refs against the source and the keys against the fixture. A reset changes the draft only.

use serde_json::{Map, Value};

use super::editor::{desktop_defaults, editor_defaults, normalize_shortcuts, Platform};
use super::normalize::DEFAULT_SIDEBAR_TABLE_PAGE_SIZE;
use crate::workspace::settings_page::SettingsCategory;

/// What one reset line assigns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetTarget {
    /// An editor-settings key.
    Editor(&'static str),
    /// A desktop-settings key.
    Desktop(&'static str),
    /// A dialog-only ref (`desktopCloseBehaviorResetPending`, `sqlFormatterConfigValid`).
    Dialog(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResetEntry {
    /// The dialog ref the Vue line assigns.
    pub vue_ref: &'static str,
    pub target: ResetTarget,
}

const fn e(vue_ref: &'static str, key: &'static str) -> ResetEntry {
    ResetEntry { vue_ref, target: ResetTarget::Editor(key) }
}

const fn d(vue_ref: &'static str, key: &'static str) -> ResetEntry {
    ResetEntry { vue_ref, target: ResetTarget::Desktop(key) }
}

const fn dialog(vue_ref: &'static str) -> ResetEntry {
    ResetEntry { vue_ref, target: ResetTarget::Dialog(vue_ref) }
}

/// `SD:1662-1692`. Not `theme` (Appearance resets it), `regexMaxMatchCount`, `generateSql*` or
/// `formatSqlOnSqlFileSave`.
pub const EDITOR: [ResetEntry; 30] = [
    e("editFontFamily", "fontFamily"),
    e("editFontSize", "fontSize"),
    e("editExecuteMode", "executeMode"),
    e("editDefaultTransactionMode", "defaultTransactionMode"),
    e("editExecuteAllOnBlankLine", "executeAllOnBlankLine"),
    e("editShowExecutionTargetPicker", "showExecutionTargetPicker"),
    e("editShowStatementRunButtons", "showStatementRunButtons"),
    e("editShowLineNumbers", "showLineNumbers"),
    e("editShowCurrentStatementFrame", "showCurrentStatementFrame"),
    e("editShowInsertValueHints", "showInsertValueHints"),
    e("editAutoAliasTables", "autoAliasTables"),
    e("editInsertSpaceAfterCompletion", "insertSpaceAfterCompletion"),
    e("editSortCompletionColumnsAlphabetically", "sortCompletionColumnsAlphabetically"),
    e("editSelectFirstCompletionOnOpen", "selectFirstCompletionOnOpen"),
    e("editCompletionTriggerMode", "completionTriggerMode"),
    e("editWordWrap", "wordWrap"),
    e("editVimModeEnabled", "vimModeEnabled"),
    e("editAutoCloseBrackets", "autoCloseBrackets"),
    e("editSqlSemanticDiagnosticsMode", "sqlSemanticDiagnosticsMode"),
    e("editSqlSemanticDiagnosticsEnabled", "sqlSemanticDiagnosticsEnabled"),
    e("editConfirmDangerousSqlExecution", "confirmDangerousSqlExecution"),
    e("editContinueOnErrorOnBatch", "continueOnErrorOnBatch"),
    e("editConfirmUnsavedSqlClose", "confirmUnsavedSqlClose"),
    e("editAppCloseUnsavedTabsMode", "appCloseUnsavedTabsMode"),
    e("editSavedSqlOpenTargetMode", "savedSqlOpenTargetMode"),
    e("editShowTableDdlHoverPreview", "showTableDdlHoverPreview"),
    e("editExternalSqlEditorMaxMb", "externalSqlEditorMaxMb"),
    e("editClickTableNavigationTarget", "clickTableNavigationTarget"),
    e("editSqlVariableSubstitutionEnabled", "sqlVariableSubstitutionEnabled"),
    e("editSqlVariableSyntaxOverrides", "sqlVariableSyntaxOverrides"),
];

/// `SD:1693-1695`.
pub const FORMATTER: [ResetEntry; 2] = [e("editSqlFormatter", "sqlFormatter"), dialog("sqlFormatterConfigValid")];

/// `SD:1696-1713`.
pub const APPEARANCE: [ResetEntry; 17] = [
    e("editTableFontFamily", "tableFontFamily"),
    e("editUiFontFamily", "uiFontFamily"),
    e("editUiScale", "uiScale"),
    e("editTheme", "theme"),
    e("editCustomThemes", "customThemes"),
    e("editActiveCustomThemeId", "activeCustomThemeId"),
    e("editAppLayout", "appLayout"),
    e("editTabLayout", "tabLayout"),
    e("editTabPlacement", "tabPlacement"),
    e("editTabGroupMode", "tabGroupMode"),
    e("editTabSortMode", "tabSortMode"),
    d("editShowTrayIcon", "show_tray_icon"),
    d("editQuitOnClose", "quit_on_close"),
    dialog("desktopCloseBehaviorResetPending"),
    d("editIconTheme", "icon_theme"),
    d("editDebugLoggingEnabled", "debug_logging_enabled"),
    d("editMetadataCacheMaxMemoryMb", "metadata_cache_max_memory_mb"),
];

/// `SD:1714-1740`. Also `updateNotificationsEnabled`, `toolbarItems`, `generateSql*` and
/// `formatSqlOnSqlFileSave`; not `sidebarConnectionSortMode`.
pub const NAVIGATION: [ResetEntry; 26] = [
    d("editSidebarTablePageSize", "sidebar_table_page_size"),
    e("editSidebarActivation", "sidebarActivation"),
    e("editSidebarObjectDisplay", "sidebarObjectDisplay"),
    e("editRoutineSourceOpenMode", "routineSourceOpenMode"),
    e("editSidebarTableSearchEnabled", "sidebarTableSearchEnabled"),
    e("editAutoSelectActiveSidebarNode", "autoSelectActiveSidebarNode"),
    e("editSidebarBrowseObjectsOnDatabaseActivation", "sidebarBrowseObjectsOnDatabaseActivation"),
    e("editOpenTabsRestoreMode", "openTabsRestoreMode"),
    e("editDisconnectTabHandlingMode", "disconnectTabHandlingMode"),
    e("editDataTabReuseMode", "dataTabReuseMode"),
    e("editOpenDataTabsNextToActive", "openDataTabsNextToActive"),
    e("editPrefillNewQueryWithSelect", "prefillNewQueryWithSelect"),
    e("editGenerateSqlIncludeDatabaseName", "generateSqlIncludeDatabaseName"),
    e("editGenerateSqlQuoteIdentifiers", "generateSqlQuoteIdentifiers"),
    e("editFormatSqlOnSqlFileSave", "formatSqlOnSqlFileSave"),
    e("editClickTableNavigationTarget", "clickTableNavigationTarget"),
    e("editUpdateNotificationsEnabled", "updateNotificationsEnabled"),
    e("editSidebarObjectInfoMode", "sidebarObjectInfoMode"),
    e("editSidebarAllowHorizontalScroll", "sidebarAllowHorizontalScroll"),
    e("editSidebarShowTooltips", "sidebarShowTooltips"),
    e("editSidebarIndent", "sidebarIndent"),
    e("editSidebarFontSize", "sidebarFontSize"),
    e("editSidebarHiddenTablePrefixes", "sidebarHiddenTablePrefixes"),
    e("editSidebarCopyTableNameSeparator", "sidebarCopyTableNameSeparator"),
    e("editSidebarCopyTableNameIncludeSchema", "sidebarCopyTableNameIncludeSchema"),
    e("editToolbarItems", "toolbarItems"),
];

/// `SD:1741-1779`. The saved type-colour schemes stay (only the active id goes back to `auto`).
pub const DATA: [ResetEntry; 37] = [
    e("editShowColumnCommentsInHeader", "showColumnCommentsInHeader"),
    e("editShowColumnTypesInHeader", "showColumnTypesInHeader"),
    e("editDataGridShowTransposeFieldMetadata", "dataGridShowTransposeFieldMetadata"),
    e("editColorizeDataGridCellTypes", "colorizeDataGridCellTypes"),
    e("editActiveDataGridTypeColorSchemeId", "activeDataGridTypeColorSchemeId"),
    e("editShowIndexIndicatorsInHeader", "showIndexIndicatorsInHeader"),
    e("editCompactColumnHeaderActions", "compactColumnHeaderActions"),
    e("editDataGridQuickEntry", "dataGridQuickEntry"),
    e("editDataGridFilterEditorView", "dataGridFilterEditorView"),
    e("editDataGridKeepFilterEditorExpanded", "dataGridKeepFilterEditorExpanded"),
    e("editDataGridTextFilterPanelHeight", "dataGridTextFilterPanelHeight"),
    e("editDefaultAutoKeepResults", "defaultAutoKeepResults"),
    e("editMultiStatementDefaultView", "multiStatementDefaultView"),
    e("editDataGridAutoTransposeSingleRow", "dataGridAutoTransposeSingleRow"),
    e("editDataGridCellDetailButtonVisible", "dataGridCellDetailButtonVisible"),
    e("editDataGridCrosshairHighlight", "dataGridCrosshairHighlight"),
    e("editFlatteningMultiLineText", "flatteningMultiLineText"),
    e("editDataGridShowWhitespace", "dataGridShowWhitespace"),
    e("editPageSize", "pageSize"),
    e("editTableOpenPageSize", "tableOpenPageSize"),
    e("editQueryResultMaxRowsEnabled", "queryResultMaxRowsEnabled"),
    e("editQueryResultMaxRows", "queryResultMaxRows"),
    e("editInfiniteScroll", "infiniteScroll"),
    e("editRegexMaxMatchCount", "regexMaxMatchCount"),
    e("editAutoCalculateTotalRows", "autoCalculateTotalRows"),
    d("editDuckDbWorkerProcessIsolation", "duckdb_worker_process_isolation"),
    d("editDuckDbWorkerMaxProcesses", "duckdb_worker_max_processes"),
    e("editTableColumnTemplateRows", "tableColumnTemplateFields"),
    e("editRedisKeyTemplates", "redisKeyTemplates"),
    e("editExportBatchSize", "exportBatchSize"),
    e("editCsvQuoteMode", "csvQuoteMode"),
    e("editGlobalDateTimeDisplayFormat", "globalDateTimeDisplayFormat"),
    e("editGlobalDateTimeExportFormat", "globalDateTimeExportFormat"),
    e("editGlobalDateTimeImportFormat", "globalDateTimeImportFormat"),
    e("editExportRowLimitEnabled", "exportRowLimitEnabled"),
    e("editExportRowLimit", "exportRowLimit"),
    e("editQueryExportKeysetOptimizationEnabled", "queryExportKeysetOptimizationEnabled"),
];

pub const SHORTCUTS: [ResetEntry; 1] = [e("editShortcuts", "shortcuts")];
pub const SNIPPETS: [ResetEntry; 1] = [e("editSnippets", "snippets")];
pub const ABOUT: [ResetEntry; 1] = [e("editUpdateDownloadSource", "updateDownloadSource")];

/// The reset list of `tab` (empty for tabs Vue does not reset).
pub fn entries(tab: SettingsCategory) -> &'static [ResetEntry] {
    match tab {
        SettingsCategory::Editor => &EDITOR,
        SettingsCategory::Formatter => &FORMATTER,
        SettingsCategory::Appearance => &APPEARANCE,
        SettingsCategory::Navigation => &NAVIGATION,
        SettingsCategory::Data => &DATA,
        SettingsCategory::Shortcuts => &SHORTCUTS,
        SettingsCategory::Snippets => &SNIPPETS,
        SettingsCategory::About => &ABOUT,
        _ => &[],
    }
}

/// The value a reset line assigns to an editor key, in draft form (what the Apply draft holds for
/// that key: textareas as their normalized arrays, column-template rows as their settings lines).
pub fn editor_value(key: &str, platform: Platform) -> Value {
    match key {
        // `normalizeSqlVariableSyntaxOverrides(DEFAULT…)`: nothing overridden.
        "sqlVariableSyntaxOverrides" => Value::Object(Map::new()),
        // `normalizeShortcutSettings(DEFAULT_EDITOR_SETTINGS.shortcuts)`: the platform defaults.
        "shortcuts" => Value::Object(normalize_shortcuts(None, platform)),
        _ => super::editor::owner_default(key).or_else(|| editor_defaults().get(key)).cloned().unwrap_or(Value::Null),
    }
}

/// The value a reset line assigns to a desktop key.
pub fn desktop_value(key: &str) -> Value {
    match key {
        "sidebar_table_page_size" => Value::from(DEFAULT_SIDEBAR_TABLE_PAGE_SIZE),
        _ => desktop_defaults().get(key).cloned().unwrap_or(Value::Null),
    }
}
