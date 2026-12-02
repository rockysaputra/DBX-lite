//! Field specs of the settings tabs: one [`FieldSpec`] per labelled control, in the order the
//! `EditorSettingsDialog.vue` template (`SD`) renders them. The page modules build their sections
//! from these with the shared widgets in `workspace/settings_page/form.rs`; the order tests in
//! `tests/settings_parity.rs` compare `label_key` with the `<Label>` keys of each Vue section.

use crate::settings::normalize::COPY_SEPARATOR_OPTIONS;
use crate::workspace::settings_page::SettingsCategory;

/// Where a setting is stored: the `dbx-editor-settings` record (camelCase keys) or the desktop
/// settings (`DesktopSettings`, snake_case keys).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SettingsStoreKind {
    Editor,
    Desktop,
}

/// The control a field renders as.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum FieldKind {
    /// `Switch` in a `settings-item` row.
    Switch,
    /// `Select` over these values (labels come from the page).
    Select(&'static [&'static str]),
    /// `Input type="number"` with these bounds.
    Number {
        min: f64,
        max: f64,
        step: f64,
    },
    Text,
    TextArea,
    /// A textarea edited as one entry per line, stored as a string array.
    Lines,
    /// Choice cards over these values.
    Cards(&'static [&'static str]),
    /// A control the page draws itself (a dialog button, a grid, two keys in one row).
    Custom,
}

/// One labelled control of a settings tab.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct FieldSpec {
    /// Element id and debug selector.
    pub id: &'static str,
    /// The stored key (`store` says which record).
    pub key: &'static str,
    pub store: SettingsStoreKind,
    /// The control's `<Label>` (`t("settings.…")`).
    pub label_key: &'static str,
    /// The `HelpTooltip` or muted description text under the label, when the control has one.
    pub help_key: Option<&'static str>,
    pub kind: FieldKind,
    pub tab: SettingsCategory,
}

const fn editor(
    id: &'static str,
    key: &'static str,
    label_key: &'static str,
    help_key: Option<&'static str>,
    kind: FieldKind,
    tab: SettingsCategory,
) -> FieldSpec {
    FieldSpec { id, key, store: SettingsStoreKind::Editor, label_key, help_key, kind, tab }
}

const fn desktop(
    id: &'static str,
    key: &'static str,
    label_key: &'static str,
    help_key: Option<&'static str>,
    kind: FieldKind,
    tab: SettingsCategory,
) -> FieldSpec {
    FieldSpec { id, key, store: SettingsStoreKind::Desktop, label_key, help_key, kind, tab }
}

use FieldKind::{Cards, Custom, Lines, Number, Select, Switch};
use SettingsCategory::{Data as D, Navigation as N};

/// The Navigation tab (`SD:6323-6741`), 21 controls.
pub const NAVIGATION_FIELDS: [FieldSpec; 21] = [
    editor(
        "settings-sidebar-activation",
        "sidebarActivation",
        "settings.sidebarActivation",
        None,
        Cards(&["single", "double"]),
        N,
    ),
    editor(
        "settings-sidebar-browse-objects-on-database-activation",
        "sidebarBrowseObjectsOnDatabaseActivation",
        "settings.sidebarBrowseObjectsOnDatabaseActivation",
        Some("settings.sidebarBrowseObjectsOnDatabaseActivationDescription"),
        Switch,
        N,
    ),
    editor(
        "settings-data-tab-reuse-mode",
        "dataTabReuseMode",
        "settings.reuseDataTab",
        Some("settings.reuseDataTabDescription"),
        Cards(&["always-new", "same-table", "active-tab"]),
        N,
    ),
    editor(
        "settings-open-data-tabs-next-to-active",
        "openDataTabsNextToActive",
        "settings.openDataTabsNextToActive",
        Some("settings.openDataTabsNextToActiveDescription"),
        Switch,
        N,
    ),
    editor(
        "settings-sidebar-object-display",
        "sidebarObjectDisplay",
        "settings.sidebarObjectDisplay",
        None,
        Cards(&["grouped", "simple"]),
        N,
    ),
    editor(
        "settings-routine-source-open-mode",
        "routineSourceOpenMode",
        "settings.routineSourceOpenMode",
        Some("settings.routineSourceOpenModeQueryTabDescription"),
        Cards(&["query-tab", "dialog"]),
        N,
    ),
    // A switch over a string: on is `ddl`, off is `data`.
    editor(
        "settings-click-table-navigation-target",
        "clickTableNavigationTarget",
        "settings.clickTableNavigationTarget",
        Some("settings.clickTableNavigationTargetDescription"),
        Custom,
        N,
    ),
    editor(
        "settings-prefill-new-query-with-select",
        "prefillNewQueryWithSelect",
        "settings.prefillNewQueryWithSelect",
        Some("settings.prefillNewQueryWithSelectDescription"),
        Switch,
        N,
    ),
    editor(
        "settings-sidebar-table-search-enabled",
        "sidebarTableSearchEnabled",
        "settings.sidebarTableSearchEnabled",
        Some("settings.sidebarTableSearchEnabledDescription"),
        Switch,
        N,
    ),
    editor(
        "settings-auto-select-active-sidebar-node",
        "autoSelectActiveSidebarNode",
        "settings.autoSelectActiveSidebarNode",
        Some("settings.autoSelectActiveSidebarNodeDescription"),
        Switch,
        N,
    ),
    editor(
        "settings-open-tabs-restore-mode",
        "openTabsRestoreMode",
        "settings.openTabsRestoreMode",
        Some("settings.openTabsRestoreModeDescription"),
        Select(&["all", "pinned", "none"]),
        N,
    ),
    editor(
        "settings-disconnect-tab-handling-mode",
        "disconnectTabHandlingMode",
        "settings.disconnectTabHandlingMode",
        Some("settings.disconnectTabHandlingModeDescription"),
        Select(&["close-tabs", "keep-tabs-clear-results", "keep-tabs-keep-results"]),
        N,
    ),
    editor(
        "settings-sidebar-object-info-mode",
        "sidebarObjectInfoMode",
        "settings.sidebarObjectInfoMode",
        Some("settings.sidebarObjectInfoModeDescription"),
        Select(&["comment-inline", "comment-aligned", "comment-right", "size", "hidden"]),
        N,
    ),
    editor(
        "settings-sidebar-allow-horizontal-scroll",
        "sidebarAllowHorizontalScroll",
        "settings.sidebarAllowHorizontalScroll",
        Some("settings.sidebarAllowHorizontalScrollDescription"),
        Switch,
        N,
    ),
    editor(
        "settings-sidebar-show-tooltips",
        "sidebarShowTooltips",
        "settings.sidebarShowTooltips",
        Some("settings.sidebarShowTooltipsDescription"),
        Switch,
        N,
    ),
    editor(
        "settings-sidebar-indent",
        "sidebarIndent",
        "settings.sidebarIndent",
        Some("settings.sidebarIndentDescription"),
        Number { min: 4., max: 32., step: 2. },
        N,
    ),
    editor(
        "settings-sidebar-font-size",
        "sidebarFontSize",
        "settings.sidebarFontSize",
        Some("settings.sidebarFontSizeDescription"),
        Number { min: 9., max: 24., step: 1. },
        N,
    ),
    editor(
        "settings-sidebar-hidden-table-prefixes",
        "sidebarHiddenTablePrefixes",
        "settings.sidebarHiddenTablePrefixes",
        Some("settings.sidebarHiddenTablePrefixesDescription"),
        Lines,
        N,
    ),
    editor(
        "settings-sidebar-copy-table-name-separator",
        "sidebarCopyTableNameSeparator",
        "settings.sidebarCopyTableNameSeparator",
        Some("settings.sidebarCopyTableNameSeparatorDescription"),
        Select(&COPY_SEPARATOR_OPTIONS),
        N,
    ),
    editor(
        "settings-sidebar-copy-table-name-include-schema",
        "sidebarCopyTableNameIncludeSchema",
        "settings.sidebarCopyTableNameIncludeSchema",
        Some("settings.sidebarCopyTableNameIncludeSchemaDescription"),
        Switch,
        N,
    ),
    desktop(
        "settings-sidebar-table-page-size",
        "sidebar_table_page_size",
        "settings.sidebarTablePageSize",
        Some("settings.sidebarTablePageSizeDescription"),
        Number { min: 100., max: 10000., step: 100. },
        N,
    ),
];

const fn data_switch(
    id: &'static str,
    key: &'static str,
    label_key: &'static str,
    help_key: &'static str,
) -> FieldSpec {
    editor(id, key, label_key, Some(help_key), Switch, D)
}

/// The Data tab (`SD:6742-7495`) on desktop, 35 controls (the web-only `webSqlFileUploadMaxMb`
/// is not rendered, as `v-if="isWeb"` hides it).
pub const DATA_FIELDS: [FieldSpec; 35] = [
    editor(
        "settings-data-grid-filter-editor-view",
        "dataGridFilterEditorView",
        "settings.dataGridFilterView",
        Some("settings.dataGridFilterViewDescription"),
        Cards(&["quick", "conditions", "text"]),
        D,
    ),
    data_switch(
        "settings-data-grid-keep-filter-editor-expanded",
        "dataGridKeepFilterEditorExpanded",
        "settings.dataGridKeepFilterEditorExpanded",
        "settings.dataGridKeepFilterEditorExpandedDescription",
    ),
    // The scheme button opens the type-colour scheme dialog (`showDataGridTypeColorScheme`).
    editor(
        "settings-data-grid-type-color-scheme",
        "activeDataGridTypeColorSchemeId",
        "settings.dataGridTypeColorScheme",
        Some("settings.dataGridTypeColorSchemeDescription"),
        Custom,
        D,
    ),
    editor(
        "settings-table-open-page-size",
        "tableOpenPageSize",
        "settings.tableOpenPageSize",
        Some("settings.tableOpenPageSizeDescription"),
        Number { min: 1., max: 1_000_000., step: 1. },
        D,
    ),
    editor(
        "settings-query-page-size",
        "pageSize",
        "settings.queryPageSize",
        Some("settings.queryPageSizeDescription"),
        Number { min: 1., max: 1_000_000., step: 1. },
        D,
    ),
    data_switch(
        "settings-default-auto-keep-results",
        "defaultAutoKeepResults",
        "settings.defaultAutoKeepResults",
        "settings.defaultAutoKeepResultsDescription",
    ),
    editor(
        "settings-multi-statement-default-view",
        "multiStatementDefaultView",
        "settings.multiStatementDefaultView",
        Some("settings.multiStatementDefaultViewDescription"),
        Select(&["result", "summary"]),
        D,
    ),
    // The number plus the `queryResultMaxRowsEnabled` switch in one row.
    editor(
        "settings-query-result-max-rows",
        "queryResultMaxRows",
        "settings.queryResultMaxRows",
        Some("settings.queryResultMaxRowsDescription"),
        Custom,
        D,
    ),
    data_switch(
        "settings-infinite-scroll",
        "infiniteScroll",
        "settings.infiniteScroll",
        "settings.infiniteScrollDescription",
    ),
    data_switch(
        "settings-auto-calculate-total-rows",
        "autoCalculateTotalRows",
        "settings.autoCalculateTotalRows",
        "settings.autoCalculateTotalRowsDescription",
    ),
    data_switch(
        "settings-show-column-comments-in-header",
        "showColumnCommentsInHeader",
        "settings.showColumnCommentsInHeader",
        "settings.showColumnCommentsInHeaderDescription",
    ),
    data_switch(
        "settings-show-column-types-in-header",
        "showColumnTypesInHeader",
        "settings.showColumnTypesInHeader",
        "settings.showColumnTypesInHeaderDescription",
    ),
    data_switch(
        "settings-data-grid-show-transpose-field-metadata",
        "dataGridShowTransposeFieldMetadata",
        "settings.dataGridShowTransposeFieldMetadata",
        "settings.dataGridShowTransposeFieldMetadataDescription",
    ),
    data_switch(
        "settings-colorize-data-grid-cell-types",
        "colorizeDataGridCellTypes",
        "settings.colorizeDataGridCellTypes",
        "settings.colorizeDataGridCellTypesDescription",
    ),
    data_switch(
        "settings-show-index-indicators-in-header",
        "showIndexIndicatorsInHeader",
        "settings.showIndexIndicatorsInHeader",
        "settings.showIndexIndicatorsInHeaderDescription",
    ),
    data_switch(
        "settings-compact-column-header-actions",
        "compactColumnHeaderActions",
        "settings.compactColumnHeaderActions",
        "settings.compactColumnHeaderActionsDescription",
    ),
    data_switch(
        "settings-data-grid-quick-entry",
        "dataGridQuickEntry",
        "settings.dataGridQuickEntry",
        "settings.dataGridQuickEntryDescription",
    ),
    data_switch(
        "settings-data-grid-auto-transpose-single-row",
        "dataGridAutoTransposeSingleRow",
        "settings.dataGridAutoTransposeSingleRow",
        "settings.dataGridAutoTransposeSingleRowDescription",
    ),
    data_switch(
        "settings-data-grid-cell-detail-button-visible",
        "dataGridCellDetailButtonVisible",
        "settings.dataGridCellDetailButtonVisible",
        "settings.dataGridCellDetailButtonVisibleDescription",
    ),
    data_switch(
        "settings-data-grid-crosshair-highlight",
        "dataGridCrosshairHighlight",
        "settings.dataGridCrosshairHighlight",
        "settings.dataGridCrosshairHighlightDescription",
    ),
    data_switch(
        "settings-data-grid-show-whitespace",
        "dataGridShowWhitespace",
        "settings.dataGridShowWhitespace",
        "settings.dataGridShowWhitespaceDescription",
    ),
    data_switch(
        "settings-flattening-multi-line-text",
        "flatteningMultiLineText",
        "settings.flatteningMultiLineText",
        "settings.flatteningMultiLineTextDescription",
    ),
    desktop(
        "settings-duckdb-worker-process-isolation",
        "duckdb_worker_process_isolation",
        "settings.duckDbWorkerProcessIsolation",
        Some("settings.duckDbWorkerProcessIsolationDescription"),
        Switch,
        D,
    ),
    desktop(
        "settings-duckdb-worker-max-processes",
        "duckdb_worker_max_processes",
        "settings.duckDbWorkerMaxProcesses",
        Some("settings.duckDbWorkerMaxProcessesDescription"),
        Number { min: 1., max: 16., step: 1. },
        D,
    ),
    // The three format comboboxes (searchable presets plus free text).
    editor(
        "settings-global-date-time-display-format",
        "globalDateTimeDisplayFormat",
        "settings.globalDateTimeDisplayFormat",
        Some("settings.globalDateTimeDisplayFormatDescription"),
        Custom,
        D,
    ),
    editor(
        "settings-global-date-time-export-format",
        "globalDateTimeExportFormat",
        "settings.globalDateTimeExportFormat",
        Some("settings.globalDateTimeExportFormatDescription"),
        Custom,
        D,
    ),
    editor(
        "settings-global-date-time-import-format",
        "globalDateTimeImportFormat",
        "settings.globalDateTimeImportFormat",
        Some("settings.globalDateTimeImportFormatDescription"),
        Custom,
        D,
    ),
    editor(
        "settings-redis-key-templates",
        "redisKeyTemplates",
        "settings.redisKeyTemplates",
        Some("settings.redisKeyTemplatesDescription"),
        Lines,
        D,
    ),
    editor(
        "settings-csv-quote-mode",
        "csvQuoteMode",
        "settings.csvQuoteMode",
        Some("settings.csvQuoteModeDescription"),
        Select(&["all", "necessary"]),
        D,
    ),
    editor(
        "settings-export-batch-size",
        "exportBatchSize",
        "settings.exportBatchSize",
        Some("settings.exportBatchSizeDescription"),
        Number { min: 100., max: 100_000., step: 100. },
        D,
    ),
    data_switch(
        "settings-export-row-limit-enabled",
        "exportRowLimitEnabled",
        "settings.exportRowLimitEnabled",
        "settings.exportRowLimitEnabledDescription",
    ),
    editor(
        "settings-export-row-limit",
        "exportRowLimit",
        "settings.exportRowLimit",
        Some("settings.exportRowLimitDescription"),
        Number { min: 100., max: 2_147_483_647., step: 100. },
        D,
    ),
    data_switch(
        "settings-query-export-keyset-optimization-enabled",
        "queryExportKeysetOptimizationEnabled",
        "settings.queryExportKeysetOptimizationEnabled",
        "settings.queryExportKeysetOptimizationEnabledDescription",
    ),
    desktop(
        "settings-metadata-cache-memory-limit",
        "metadata_cache_max_memory_mb",
        "settings.metadataCacheMemoryLimit",
        Some("settings.metadataCacheMemoryLimitDescription"),
        Number { min: 16., max: 512., step: 16. },
        D,
    ),
    // The per-database-type column template grid (`SD:~7400-7490`).
    editor(
        "settings-table-column-template-fields",
        "tableColumnTemplateFields",
        "settings.tableColumnTemplateFields",
        Some("settings.tableColumnTemplateFieldsDescription"),
        Custom,
        D,
    ),
];

/// The fields of `tab` in Vue order; empty for tabs without specs yet.
pub fn fields_for(tab: SettingsCategory) -> &'static [FieldSpec] {
    match tab {
        SettingsCategory::Navigation => &NAVIGATION_FIELDS,
        SettingsCategory::Data => &DATA_FIELDS,
        _ => &[],
    }
}

/// The spec with this element id.
pub fn field(id: &str) -> Option<&'static FieldSpec> {
    NAVIGATION_FIELDS.iter().chain(DATA_FIELDS.iter()).find(|spec| spec.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{I18n, Locale};
    use crate::settings::editor::{desktop_defaults, editor_defaults};

    #[test]
    fn specs_are_consistent() {
        let en = I18n::new(Locale::En);
        let mut ids = std::collections::HashSet::new();
        for tab in [SettingsCategory::Navigation, SettingsCategory::Data] {
            for spec in fields_for(tab) {
                assert_eq!(spec.tab, tab, "{}", spec.id);
                assert!(ids.insert(spec.id), "duplicate id {}", spec.id);
                assert!(en.lookup(spec.label_key).is_some(), "{} missing", spec.label_key);
                if let Some(help) = spec.help_key {
                    assert!(en.lookup(help).is_some(), "{help} missing");
                }
                let known = match spec.store {
                    SettingsStoreKind::Editor => editor_defaults().contains_key(spec.key),
                    SettingsStoreKind::Desktop => desktop_defaults().contains_key(spec.key),
                };
                assert!(known, "{} has no default", spec.key);
            }
        }
        assert_eq!(field("settings-sidebar-indent").map(|s| s.key), Some("sidebarIndent"));
        assert!(fields_for(SettingsCategory::Appearance).is_empty());
    }
}
