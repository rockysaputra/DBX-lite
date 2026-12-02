#!/usr/bin/env node
// Records how Vue normalises, drafts and resets the editor and desktop settings, as replayable
// cases for the GPUI port (crates/dbx-gpui/tests/settings_parity.rs, plan
// docs/superpowers/plans/2026-11-07-gpui-p2-8-editor-settings.md Task 1, plus `fontOptions` for
// Task 3 and `sqlVariableSyntax` for Task 4). Paths are relative to apps/desktop/src:
//
// - stores/settingsStore.ts: `normalizeEditorSettings` per key (missing, wrong type, out of range,
//   legacy, valid), `normalizeDesktopSettings`, `normalizeDuckDbWorkerMaxProcesses` and the
//   exported bounds. The module loads without a store instance.
// - lib/settings/editorSettingsDraft.ts: the draft key list, `editorSettingsPatchFromDraft`,
//   `editorSettingsDraftChanged`, the `normalize*Draft` helpers, `shouldConfirmEditorSettingsDialogClose`.
// - The per-field helpers the dialog's draft uses: lib/sidebar/sidebarTableNameDisplay.ts,
//   lib/redis/redisKeyTemplates.ts, lib/table/tableColumnTemplates.ts, lib/dataGrid/dataGridColumnNameCopy.ts,
//   lib/metadata/metadataRuntimeCache.ts, lib/dataGrid/columnFormatter.ts (`normalizeGlobalDateTimePattern`).
// - EditorSettingsDialog.vue: `resetDefaultsForTab` read as a per-tab list of assignments,
//   `settingsTabsWithApplyFooter`, `uiScaleOptions`, and `tableColumnTemplateRowsFromSettings`
//   (compiled from its verbatim text, see parity-harness.mjs).
// - components/ui/date-time-picker/dateTimePicker.ts and the DateTimePicker.vue calendar helpers
//   (`buildCalendarWeeks`, `calendarWeekDays`, `formatMonth`, `calendarFocusForMonth`, …), with the
//   `@internationalized/date` local time zone set per case.
// - lib/app/{appFonts, fontFamilyOptions}.ts and lib/editor/editorZoom.ts (Task 3), App.vue's
//   zoom step (the store clamp), lib/sql/sqlVariableSyntax.ts (Task 4).
// - `harvest`: every call the Vue specs for those modules make, with the real outputs.
//
// navigator.platform is "MacIntel" (normalisation re-resolves platform shortcut defaults); TZ=UTC
// except where a date-picker case names its zone.
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/settings-parity.mjs [--check]
import { join } from "node:path";
import { ROOT, evalSfcDeclaration, importVue, sfcDeclaration, sfcScript, sha256, writeOrCheck } from "./parity-harness.mjs";
import { installPlatform, plain, prepareHarvest, runSpecs } from "./spec-harvest.mjs";

export const OUTPUT = join(ROOT, "crates/dbx-gpui/tests/fixtures/settings-parity.json");
const SCRIPT = "scripts/gpui/settings-parity.mjs";
const PLATFORM = "MacIntel";
process.env.TZ = "UTC";
installPlatform(PLATFORM);

const HARVEST_MODULES = {
  "lib/settings/editorSettingsDraft.ts": "all",
  "lib/settings/applyEditorSettingsDraft.ts": "all",
  "components/ui/date-time-picker/dateTimePicker.ts": "all",
  "lib/redis/redisKeyTemplates.ts": "all",
  "lib/editor/editorZoom.ts": "all",
  "lib/dataGrid/queryResultRowLimit.ts": "all",
  "lib/dataGrid/dataGridTypeColorScheme.ts": "all",
};
const SPECS = [
  "lib/settings/__tests__/editorSettingsDraft.spec.ts",
  "lib/settings/__tests__/applyEditorSettingsDraft.spec.ts",
  "components/ui/date-time-picker/dateTimePickerHelpers.spec.ts",
  "lib/__tests__/redis/redisKeyTemplates.spec.ts",
  "lib/__tests__/editor/editorZoom.spec.ts",
  "lib/dataGrid/__tests__/queryResultRowLimit.spec.ts",
  "lib/__tests__/dataGrid/dataGridTypeColorScheme.spec.ts",
];
const harvest = prepareHarvest(HARVEST_MODULES);
await harvest.loadReal();

const store = await importVue("stores/settingsStore.ts");
const draftLib = await importVue("lib/settings/editorSettingsDraft.ts");
const dtp = await importVue("components/ui/date-time-picker/dateTimePicker.ts");
const intlDate = await import("@internationalized/date");

const clone = (v) => (v === undefined ? null : JSON.parse(JSON.stringify(v)));
const DEFAULTS = clone(store.normalizeEditorSettings({}));

// ---------------------------------------------------------------------------------------------
// normalizeEditorSettings, per key
// ---------------------------------------------------------------------------------------------
const ENUMS = {
  theme: ["app", "one-dark", "claude-dark", "custom", "custom:abc", "monokai"],
  executeMode: ["all", "current", "selection"],
  sqlSemanticDiagnosticsMode: ["auto", "enabled", "disabled", "on"],
  appCloseUnsavedTabsMode: ["prompt", "keep-drafts", "discard"],
  savedSqlOpenTargetMode: ["saved", "current", "new"],
  tabLayout: ["scroll", "wrap", "stack"],
  tabPlacement: ["top", "bottom", "left", "right", "middle"],
  tabGroupMode: ["none", "database-type", "database", "connection", "group"],
  tabSortMode: ["manual", "created-asc", "title-asc", "title-desc"],
  appLayout: ["classic", "separated", "other"],
  mongoViewMode: ["document", "table", "json"],
  columnWidthDensity: ["compact", "standard", "comfortable", "wide"],
  structureEditorDensity: ["compact", "standard", "comfortable", "wide"],
  dataGridFilterEditorView: ["quick", "conditions", "text", "builder"],
  dataGridRenderMode: ["dom", "canvas", "webgl"],
  dataGridSearchMode: ["filter", "highlight", "both"],
  dataGridCopyExtractor: ["smart", "raw", "tsv", "csv", "json", "markdown", "nope"],
  resultRunDisplayMode: ["tabs", "list", "grid"],
  multiStatementDefaultView: ["result", "summary", "both"],
  dataGridBooleanDisplayMode: ["dropdown", "checkbox", "toggle"],
  tableInfoActiveTab: ["ddl", "columns", "indexes", "foreignKeys", "constraints", "triggers", "partitions"],
  cellDetailPanelLayout: ["bottom", "right", "left"],
  sidebarActivation: ["single", "double", "triple"],
  sidebarConnectionSortMode: ["manual", "asc", "desc", "recent"],
  sidebarObjectDisplay: ["grouped", "simple", "flat"],
  routineSourceOpenMode: ["query-tab", "dialog", "drawer"],
  openTabsRestoreMode: ["all", "pinned", "none", "some"],
  disconnectTabHandlingMode: ["close-tabs", "keep-tabs-clear-results", "keep-tabs-keep-results", "clear-state", "keep-tabs"],
  dataTabReuseMode: ["always-new", "same-table", "active-tab", "reuse"],
  sidebarCopyTableNameSeparator: ["tab", "comma", "newline", "comma-newline", "space"],
  sidebarObjectInfoMode: ["comment-inline", "comment-aligned", "comment-right", "size", "hidden", "aligned"],
  csvQuoteMode: ["all", "necessary", "none"],
  updateDownloadSource: ["official", "cnb", "atomgit", "github"],
  objectBrowserViewMode: ["list", "grid", "tiles"],
  clickTableNavigationTarget: ["data", "ddl", "structure"],
  completionTriggerMode: ["manual", "require-prefix", "positional", "auto"],
  defaultTransactionMode: ["auto", "manual", "off"],
  activeDataGridTypeColorSchemeId: ["auto", "scheme-1", "missing"],
  activeCustomThemeId: ["default", "mine"],
  globalDateTimeDisplayFormat: ["YYYY-MM-DD HH:mm:ss", "  yyyy/MM/dd  ", "x".repeat(200), "%Y"],
  globalDateTimeExportFormat: ["YYYY-MM-DD", " "],
  globalDateTimeImportFormat: ["DD/MM/YYYY HH:mm", "\t"],
  ignoredUpdateVersion: ["1.2.3", " 1.2.3 "],
  fontFamily: ["Menlo", "  'SF Mono', monospace  ", "   "],
  uiFontFamily: ["system-ui", "  Inter  ", " "],
  tableFontFamily: ["Menlo", "  ", "'JetBrains Mono', monospace"],
};
// Numbers: probes around every bound the store or its helpers use.
const NUMBER_PROBES = [-1, 0, 0.5, 0.69, 0.7, 0.704, 0.755, 1, 1.234, 1.5, 2, 2.01, 3, 4, 7.6, 8, 9, 10, 12.4, 12.5, 13, 16, 17, 24, 25, 32, 33, 99, 100, 101, 119.5, 120, 167.6, 168, 239, 240, 260, 359, 360, 512, 900, 901, 999, 1000, 1000.4, 2000, 4096, 5000, 9999.5, 10000, 10001, 50000, 50001, 100000, 100001, 1000000, 1000001, 2147483647, 2147483648, 1e12];
const KEY_EXTRAS = {
  // Legacy keys and cross-key rules.
  sqlSemanticDiagnosticsMode: [
    ["legacy enabled true", { sqlSemanticDiagnosticsEnabled: true }],
    ["legacy enabled false", { sqlSemanticDiagnosticsEnabled: false }],
    ["mode wins over legacy", { sqlSemanticDiagnosticsMode: "disabled", sqlSemanticDiagnosticsEnabled: true }],
    ["legacy non-boolean", { sqlSemanticDiagnosticsEnabled: "yes" }],
  ],
  executeMode: [
    ["old default version resets", { executeMode: "all", executeModeDefaultVersion: 0 }],
    ["current version keeps", { executeMode: "all", executeModeDefaultVersion: 1 }],
    ["future version keeps", { executeMode: "all", executeModeDefaultVersion: 7 }],
    ["string version", { executeMode: "all", executeModeDefaultVersion: "1" }],
  ],
  globalQueryTimeoutSecs: [
    ["legacy queryTimeoutSecs", { queryTimeoutSecs: 30 }],
    ["new wins over legacy", { globalQueryTimeoutSecs: 45, queryTimeoutSecs: 30 }],
  ],
  timeoutInheritanceMigrationVersion: [
    ["legacy query migration version", { queryTimeoutInheritanceMigrationVersion: 1 }],
    ["legacy query migration version 0", { queryTimeoutInheritanceMigrationVersion: 0 }],
    ["fractional", { timeoutInheritanceMigrationVersion: 2.7 }],
  ],
  connectTimeoutInheritConnectionIds: [["dedupe and trim", { connectTimeoutInheritConnectionIds: [" a ", "a", "", "  ", 3, null, "b"] }]],
  queryTimeoutInheritConnectionIds: [["dedupe and trim", { queryTimeoutInheritConnectionIds: ["x", " x", "y", {}] }]],
  dataGridKeepFilterEditorExpanded: [
    ["legacy auto-hide false", { dataGridAutoHideFilterBuilder: false }],
    ["legacy auto-hide true", { dataGridAutoHideFilterBuilder: true }],
    ["present non-boolean ignores legacy", { dataGridKeepFilterEditorExpanded: "yes", dataGridAutoHideFilterBuilder: false }],
    ["present null ignores legacy", { dataGridKeepFilterEditorExpanded: null, dataGridAutoHideFilterBuilder: false }],
  ],
  sidebarBrowseObjectsOnDatabaseActivation: [
    ["legacy single-click false", { sidebarOpenDatabaseOnSingleClick: false }],
    ["legacy single-click true", { sidebarOpenDatabaseOnSingleClick: true }],
    ["explicit wins", { sidebarBrowseObjectsOnDatabaseActivation: false, sidebarOpenDatabaseOnSingleClick: true }],
  ],
  openTabsRestoreMode: [
    ["legacy restore true", { restoreOpenTabsOnLaunch: true }],
    ["legacy restore false", { restoreOpenTabsOnLaunch: false }],
    ["mode wins", { openTabsRestoreMode: "pinned", restoreOpenTabsOnLaunch: false }],
  ],
  disconnectTabHandlingMode: [
    ["legacy close true", { closeQueryTabsOnDisconnect: true }],
    ["legacy close false", { closeQueryTabsOnDisconnect: false }],
    ["mode wins", { disconnectTabHandlingMode: "keep-tabs-keep-results", closeQueryTabsOnDisconnect: true }],
  ],
  dataTabReuseMode: [
    ["legacy reuse true", { reuseDataTab: true }],
    ["legacy reuse false", { reuseDataTab: false }],
    ["mode wins", { dataTabReuseMode: "active-tab", reuseDataTab: false }],
  ],
  sidebarObjectInfoMode: [
    ["legacy hidden layout", { sidebarTableCommentLayout: "hidden" }],
    ["legacy aligned layout", { sidebarTableCommentLayout: "aligned" }],
    ["legacy hide comments", { sidebarHideTableComments: true }],
    ["legacy show sizes", { sidebarShowDatabaseSizes: true }],
    ["legacy hide beats sizes", { sidebarHideTableComments: true, sidebarShowDatabaseSizes: true }],
    ["legacy sizes beats aligned", { sidebarShowDatabaseSizes: true, sidebarTableCommentLayout: "aligned" }],
  ],
  sidebarHiddenTablePrefixes: [
    ["array trimmed", { sidebarHiddenTablePrefixes: [" t_", "t_", "", "  ", "tmp_", 5, null] }],
    ["newline text", { sidebarHiddenTablePrefixes: "t_\n tmp_ \n\nt_" }],
    ["comma text", { sidebarHiddenTablePrefixes: "t_,tmp_" }],
  ],
  redisKeyTemplates: [
    ["array", { redisKeyTemplates: ["user:{id}", " user:{id} ", "", "session:*"] }],
    ["text", { redisKeyTemplates: "user:{id}\n\nsession:*\nuser:{id}" }],
  ],
  tableColumnTemplateFields: [
    ["valid lines", { tableColumnTemplateFields: ["id bigint", "created_at timestamp", " name ", ""] }],
    ["non-strings", { tableColumnTemplateFields: [1, null, "ok"] }],
  ],
  customThemes: [
    ["renamed 默认", { customThemes: [{ id: "default", name: "默认", colors: { keyword: "#111111" } }] }],
    ["merges colors and ddlColors", { customThemes: [{ id: "a", name: "A", colors: {}, ddlColors: { keyword: "#222222" } }] }],
    ["migrates legacy customThemeColors", { customThemeColors: { keyword: "#333333" } }],
    ["empty list with legacy colors", { customThemes: [], customThemeColors: { string: "#444444" } }],
  ],
  customThemeColors: [["partial merge", { customThemeColors: { keyword: "#555555", unknown: "#000" } }]],
  toolbarItems: [
    ["partial", { toolbarItems: { ai: false, github: false } }],
    ["exclusive missing adopts true", { toolbarItems: { exclusiveRightSidebarPanels: undefined, history: false } }],
    ["exclusive false kept", { toolbarItems: { exclusiveRightSidebarPanels: false } }],
    ["exclusive non-boolean", { toolbarItems: { exclusiveRightSidebarPanels: 0 } }],
  ],
  tabGroupCustomizations: [
    [
      "validated",
      {
        tabGroupCustomizations: {
          " conn:a ": { name: "  Team A  ", color: "#ABCDEF" },
          "conn:b": { name: "", color: "red" },
          "": { name: "x" },
          "conn:c": { color: " #00ff00 " },
          "conn:d": "nope",
          "conn:e": { name: "y".repeat(100) },
        },
      },
    ],
  ],
  dataGridTypeColorSchemes: [
    ["one valid scheme and an active id", { dataGridTypeColorSchemes: [{ id: "s1", name: "Mine", colors: {} }], activeDataGridTypeColorSchemeId: "s1" }],
    ["active id missing from list", { dataGridTypeColorSchemes: [], activeDataGridTypeColorSchemeId: "s1" }],
  ],
  snippets: [
    ["empty list kept empty", { snippets: [] }],
    ["invalid entries dropped, duplicate prefix dropped", { snippets: [{ id: "a", label: "A", prefix: "sel", body: "SELECT 1" }, { id: "b", label: "B", prefix: "sel", body: "x" }, { id: "", label: "C", prefix: "c", body: "" }, { id: "d", label: "D", prefix: "d", body: "d", enabled: false }] }],
    ["all invalid falls back to defaults", { snippets: [{ id: "x" }] }],
  ],
  sqlShortcuts: [["valid entries", { sqlShortcuts: [{ id: "a", label: "A", shortcut: " Alt+1 ", sql: "SELECT 1" }, { id: "b", label: "B", shortcut: "Alt+2", sql: "x", enabled: false }, { id: "c" }] }]],
  shortcuts: [
    ["custom", { shortcuts: { executeSql: "Mod+R" } }],
    ["legacy copyCurrentRow migration", { shortcuts: { copyCurrentRow: "", editTableStructure: "Mod+D" } }],
  ],
  sqlFormatter: [
    ["partial", { sqlFormatter: { keywordCase: "lower", tabWidth: 4 } }],
    ["invalid values", { sqlFormatter: { keywordCase: "weird", tabWidth: -1, useTabs: "yes" } }],
  ],
  sqlVariableSyntaxOverrides: [
    ["sparse false only", { sqlVariableSyntaxOverrides: { mysql: { shell: false, named: true, atSet: false }, postgres: { positional: true }, oracle: "x", sqlite: null } }],
    ["array ignored", { sqlVariableSyntaxOverrides: [{ mysql: { shell: false } }] }],
  ],
  columnFormatters: [["mixed", { columnFormatters: { "c1": { type: "datetime", pattern: "YYYY" }, c2: "nope", c3: null } }]],
  customColumnFormatters: [["mixed", { customColumnFormatters: { a: { id: "f1", name: "F1", expression: "value" }, b: 7 } }]],
  dataGridExtractorOptions: [
    ["legacy NULL text migrates", { dataGridExtractorOptions: { dsv: { nullText: "NULL" } } }],
    ["current version keeps NULL", { dataGridExtractorOptions: { dsv: { nullText: "NULL" } }, dataGridExtractorOptionsMigrationVersion: 1 }],
  ],
  backgroundImage: [["partial", { backgroundImage: { enabled: true, opacity: 2 } }]],
  fontSize: [["no validation (nullish only)", { fontSize: "14" }]],
  uiScale: [["float noise rounds to 2 decimals", { uiScale: 1.1 + 0.1 }]],
};

function probesFor(key, def) {
  const probes = [["missing", {}]];
  const put = (name, value) => probes.push([name, { [key]: value }]);
  put("null", null);
  if (typeof def === "boolean") {
    put("true", true);
    put("false", false);
    put("string", "true");
    put("number", 1);
  } else if (typeof def === "number") {
    for (const n of NUMBER_PROBES) put(`number ${n}`, n);
    put("numeric string", "100");
    put("boolean", true);
  } else if (typeof def === "string") {
    put("empty string", "");
    put("number", 5);
    put("boolean", false);
    for (const v of ENUMS[key] ?? ["garbage"]) put(`value ${JSON.stringify(v)}`, v);
  } else if (Array.isArray(def)) {
    put("empty array", []);
    put("object", { a: 1 });
    put("string", "x");
  } else {
    put("empty object", {});
    put("array", []);
    put("string", "x");
  }
  for (const [name, input] of KEY_EXTRAS[key] ?? []) probes.push([name, input]);
  return probes;
}

function normalizeFixture() {
  const cases = [];
  for (const key of Object.keys(DEFAULTS)) {
    for (const [name, input] of probesFor(key, DEFAULTS[key])) {
      const output = clone(store.normalizeEditorSettings(clone(input) ?? {}));
      const changed = Object.fromEntries(Object.entries(output).filter(([k, v]) => k === key || JSON.stringify(v) !== JSON.stringify(DEFAULTS[k])));
      cases.push({ key, name, input: clone(input), output: changed });
    }
  }
  return cases;
}

// ---------------------------------------------------------------------------------------------
// Desktop settings
// ---------------------------------------------------------------------------------------------
function desktopFixture() {
  const inputs = [
    ["null", null],
    ["empty", {}],
    ["icon theme black", { icon_theme: "black" }],
    ["icon theme other", { icon_theme: "white" }],
    ["page size 250", { sidebar_table_page_size: 250 }],
    ["page size 0", { sidebar_table_page_size: 0 }],
    ["page size -5", { sidebar_table_page_size: -5 }],
    ["page size fractional", { sidebar_table_page_size: 12.5 }],
    ["page size huge", { sidebar_table_page_size: 1e9 }],
    ["page size string", { sidebar_table_page_size: "500" }],
    ...[0, 1, 2.4, 2.5, 16, 17, -3, "4", null].map((v) => [`duckdb processes ${JSON.stringify(v)}`, { duckdb_worker_max_processes: v }]),
    ...[0, 1, 16, 63.5, 64, 512, 4096, 100000, -1, "64", null].map((v) => [`metadata cache ${JSON.stringify(v)}`, { metadata_cache_max_memory_mb: v }]),
    ["isolation true", { duckdb_worker_process_isolation: true }],
    ["isolation null", { duckdb_worker_process_isolation: null }],
    ["dirs trimmed", { saved_sql_sync_dir: "  /sync  ", driver_store_dir: "   ", plugin_store_dir: "/p", agent_store_dir: null }],
    ["booleans", { show_tray_icon: false, quit_on_close: true, close_action_prompted: true, debug_logging_enabled: true }],
    ["unknown key dropped", { mystery: 1 }],
  ];
  return {
    desktopDefaults: clone(store.DEFAULT_DESKTOP_SETTINGS),
    desktopNormalize: inputs.map(([name, input]) => ({ name, input, output: clone(store.normalizeDesktopSettings(input)) })),
    duckDbWorkerMaxProcesses: [-1, 0, 1, 1.49, 1.5, 4, 15.5, 16, 17, "8", null, true].map((value) => ({ value, result: store.normalizeDuckDbWorkerMaxProcesses(value) })),
    bounds: {
      DEFAULT_SIDEBAR_TABLE_PAGE_SIZE: store.DEFAULT_SIDEBAR_TABLE_PAGE_SIZE,
      DUCKDB_WORKER_MAX_PROCESSES_MIN: store.DUCKDB_WORKER_MAX_PROCESSES_MIN,
      DUCKDB_WORKER_MAX_PROCESSES_MAX: store.DUCKDB_WORKER_MAX_PROCESSES_MAX,
      DUCKDB_WORKER_MAX_PROCESSES_DEFAULT: store.DUCKDB_WORKER_MAX_PROCESSES_DEFAULT,
      SIDEBAR_INDENT_MIN: store.SIDEBAR_INDENT_MIN,
      SIDEBAR_INDENT_MAX: store.SIDEBAR_INDENT_MAX,
      SIDEBAR_FONT_SIZE_MIN: store.SIDEBAR_FONT_SIZE_MIN,
      SIDEBAR_FONT_SIZE_MAX: store.SIDEBAR_FONT_SIZE_MAX,
      TABLE_FONT_SIZE_MIN: store.TABLE_FONT_SIZE_MIN,
      TABLE_FONT_SIZE_MAX: store.TABLE_FONT_SIZE_MAX,
      STORAGE_KEY: store.STORAGE_KEY,
    },
  };
}

// ---------------------------------------------------------------------------------------------
// Draft (lib/settings/editorSettingsDraft.ts)
// ---------------------------------------------------------------------------------------------
function draftFixture() {
  const base = draftLib.editorSettingsDraftFromSettings(store.normalizeEditorSettings({}));
  const edits = [
    ["no edits", {}],
    ["one switch", { wordWrap: true }],
    ["switch toggled back", { wordWrap: false }],
    ["page size normalised equal", { pageSize: "100" }],
    ["page size fractional", { pageSize: 250.6 }],
    ["page size invalid", { pageSize: -1 }],
    ["query max rows", { queryResultMaxRows: 5000 }],
    ["query max rows invalid", { queryResultMaxRows: "abc" }],
    ["external sql max", { externalSqlEditorMaxMb: 1e9 }],
    ["completion trigger invalid", { completionTriggerMode: "auto" }],
    ["completion trigger", { completionTriggerMode: "manual" }],
    ["redis templates text", { redisKeyTemplates: "a:*\nb:*" }],
    ["redis templates same", { redisKeyTemplates: [] }],
    ["background image", { backgroundImage: { enabled: true } }],
    ["nested shortcuts", { shortcuts: { ...base.shortcuts, executeSql: "Mod+R" } }],
    ["nested formatter", { sqlFormatter: { ...base.sqlFormatter, tabWidth: 4 } }],
    ["toolbar items", { toolbarItems: { ...base.toolbarItems, ai: false } }],
    ["several", { sidebarIndent: 20, sidebarHiddenTablePrefixes: ["t_"], csvQuoteMode: "necessary", uiScale: 1.25 }],
    ["key outside the draft list is ignored", { compactTabTitle: true }],
  ];
  const patches = edits.map(([name, edit]) => {
    const draft = { ...clone(base), ...clone(edit) };
    return { name, edit: clone(edit), patch: clone(draftLib.editorSettingsPatchFromDraft(draft, base)), changed: draftLib.editorSettingsDraftChanged(draft, base) };
  });
  const partial = [
    ["empty", {}],
    ["two keys", { wordWrap: true, pageSize: 33.3 }],
    ["unknown and outside keys dropped", { mystery: 1, compactTabTitle: true, redisKeyTemplates: "x\ny" }],
  ].map(([name, input]) => ({ name, input, patch: clone(draftLib.editorSettingsDraftPatchFromSettings(input)) }));
  return {
    draftKeys: [...draftLib.EDITOR_SETTINGS_DRAFT_KEYS],
    draftFromDefaults: clone(base),
    draftPatch: patches,
    draftPatchFromSettings: partial,
    confirmClose: [true, false].flatMap((nextOpen) => [true, false].map((hasUnsavedChanges) => ({ nextOpen, hasUnsavedChanges, confirm: draftLib.shouldConfirmEditorSettingsDialogClose(nextOpen, hasUnsavedChanges) }))),
    pageSizeDraft: [0, 1, 50, 99.5, 100, 1000000, 1000001, -3, "250", "abc", null, true].map((value) => ({ value, result: draftLib.normalizeTableOpenPageSizeDraft(value) })),
    queryResultMaxRowsDraft: [0, 1, 99.5, 100000, 2147483647, 2147483648, -3, "250", "abc", null].map((value) => ({ value, result: draftLib.normalizeQueryResultMaxRowsDraft(value) })),
  };
}

// ---------------------------------------------------------------------------------------------
// EditorSettingsDialog.vue: reset lists, footer tabs, UI scale options, column template rows
// ---------------------------------------------------------------------------------------------
const SD_PATH = "components/editor/EditorSettingsDialog.vue";

/** `resetDefaultsForTab` as `{tab: [{ref, store, key, expression}]}` in source order. */
function resetLists(script) {
  const body = sfcDeclaration(script, "resetDefaultsForTab", "EditorSettingsDialog.vue");
  const tabs = {};
  let current = null;
  for (const line of body.split("\n")) {
    const tab = line.match(/tab === "([a-z]+)"/);
    if (tab) current = tabs[tab[1]] = [];
    const assign = line.match(/^\s*(\w+)\.value = (.+);\s*$/);
    if (!assign || !current) continue;
    const [, refName, expression] = assign;
    const editor = expression.match(/DEFAULT_EDITOR_SETTINGS\.(\w+)/);
    const desktop = expression.match(/DEFAULT_DESKTOP_SETTINGS\.(\w+)/);
    const entry = { ref: refName, expression };
    if (editor) Object.assign(entry, { store: "editor", key: editor[1] });
    else if (desktop) Object.assign(entry, { store: "desktop", key: desktop[1] });
    else if (refName === "editSidebarTablePageSize") Object.assign(entry, { store: "desktop", key: "sidebar_table_page_size" });
    else if (refName === "editSnippets") Object.assign(entry, { store: "editor", key: "snippets" });
    else Object.assign(entry, { store: "dialog", key: null });
    current.push(entry);
  }
  return tabs;
}

function sdFixture() {
  const script = sfcScript(SD_PATH);
  const decl = (name) => sfcDeclaration(script, name, "EditorSettingsDialog.vue");
  const evalIn = (name, scope) => evalSfcDeclaration(decl(name), name, scope, "EditorSettingsDialog.vue");
  const settingsTabsWithApplyFooter = [...evalIn("settingsTabsWithApplyFooter", {})];
  const uiScaleOptions = evalIn("uiScaleOptions", {});
  return {
    resetDefaults: resetLists(script),
    settingsTabsWithApplyFooter,
    uiScaleOptions: plain(uiScaleOptions),
    sfcSourceHashes: Object.fromEntries(["resetDefaultsForTab", "persistSettings", "hasChanges", "currentEditorSettingsDraft", "tableColumnTemplateRowsFromSettings", "updateQueryResultMaxRowsInput", "updateExternalSqlEditorMaxMbInput"].map((n) => [`EditorSettingsDialog.vue#${n}`, sha256(decl(n))])),
  };
}

async function fieldHelpersFixture() {
  const prefixes = await importVue("lib/sidebar/sidebarTableNameDisplay.ts");
  const redis = await importVue("lib/redis/redisKeyTemplates.ts");
  const templates = await importVue("lib/table/tableColumnTemplates.ts");
  const separators = await importVue("lib/dataGrid/dataGridColumnNameCopy.ts");
  const sidebarCopy = await importVue("lib/sidebar/sidebarTableNameCopy.ts");
  const metadata = await importVue("lib/metadata/metadataRuntimeCache.ts");
  const columnFormatter = await importVue("lib/dataGrid/columnFormatter.ts");
  const textValues = ["", "t_", "t_\ntmp_", " t_ \n\n tmp_ \r\n", "t_\nt_\nT_", "a,b", "\t", null, 5, ["x", " y ", "", "x"], ["", "  "]];
  const script = sfcScript(SD_PATH);
  const rowsFromSettings = evalSfcDeclaration(sfcDeclaration(script, "tableColumnTemplateRowsFromSettings", "EditorSettingsDialog.vue"), "tableColumnTemplateRowsFromSettings", { parseTableColumnTemplateFields: templates.parseTableColumnTemplateFields, EMPTY_TABLE_COLUMN_TEMPLATE_DATA_TYPE: templates.EMPTY_TABLE_COLUMN_TEMPLATE_DATA_TYPE, uuid: (() => {
    let n = 0;
    return () => `row-${++n}`;
  })() }, "EditorSettingsDialog.vue");
  const templateInputs = [
    [],
    ["id"],
    ["id bigint"],
    ["created_at | mysql:datetime | postgres:timestamptz | default:CURRENT_TIMESTAMP | comment:Created"],
    ["deleted_at | required:false", "  ", " | mysql:int"],
    ["id | mysql:bigint", "id | postgres:bigserial", "id | mysql:int"],
    ["note | mysql:<empty> | comment:a | b"],
    ["tenant_id | sqlserver:uniqueidentifier | required:true | default:NEWID()"],
    [5, null, "ok"],
    "notarray",
  ];
  const templateCases = templateInputs.map((input) => {
    let rows = null;
    try {
      rows = plain(rowsFromSettings(Array.isArray(input) ? input : []));
    } catch (error) {
      rows = { throws: String(error?.message ?? error) };
    }
    return {
      input,
      normalized: plain(templates.normalizeTableColumnTemplateFields(input)),
      parsed: plain(templates.parseTableColumnTemplateFields(input)),
      rows,
      rowsToSettings: Array.isArray(rows) ? plain(templates.tableColumnTemplateRowsToSettings(rows)) : null,
    };
  });
  return {
    hiddenTablePrefixes: textValues.map((value) => ({ value, result: prefixes.normalizeSidebarHiddenTablePrefixes(value) })),
    redisKeyTemplates: textValues.map((value) => ({ value, result: redis.normalizeRedisKeyTemplates(value), textarea: redis.redisKeyTemplatesToTextarea(Array.isArray(value) ? value : null) })),
    columnTemplates: {
      databaseTypes: [...templates.TABLE_COLUMN_TEMPLATE_DATABASE_TYPES],
      emptyDataType: templates.EMPTY_TABLE_COLUMN_TEMPLATE_DATA_TYPE,
      cases: templateCases,
    },
    copySeparators: {
      options: [...separators.COLUMN_NAME_COPY_SEPARATOR_OPTIONS],
      labels: { ...separators.COLUMN_NAME_COPY_SEPARATOR_LABELS },
      values: { ...separators.COLUMN_NAME_COPY_SEPARATOR_VALUES },
      normalize: ["tab", "comma", "newline", "comma-newline", "space", "", null, 1].map((value) => ({ value, result: sidebarCopy.normalizeSidebarCopyTableNameSeparator(value) })),
    },
    metadataCacheMemoryMb: {
      default: metadata.METADATA_CACHE_DEFAULT_MEMORY_MB,
      cases: [-1, 0, 1, 15.5, 16, 63.5, 64, 512, 1024, 4096, 8192, 100000, "64", null, true].map((value) => ({ value, result: metadata.normalizeMetadataCacheMemoryMb(value) })),
    },
    globalDateTimePattern: ["", " ", "YYYY-MM-DD", "  YYYY-MM-DD HH:mm:ss  ", "x".repeat(300), null, 5, "%Y-%m"].map((value) => ({ value, result: columnFormatter.normalizeGlobalDateTimePattern(value) })),
  };
}

// ---------------------------------------------------------------------------------------------
// Date-time picker
// ---------------------------------------------------------------------------------------------
const TZS = ["UTC", "America/New_York", "Asia/Shanghai"];

function withZone(zone, fn) {
  intlDate.setLocalTimeZone(zone);
  try {
    return fn();
  } finally {
    intlDate.resetLocalTimeZone();
  }
}

const fields = (v) => (v ? { year: v.year, month: v.month, day: v.day, hour: v.hour, minute: v.minute, second: v.second, millisecond: v.millisecond } : null);

function datePickerFixture() {
  const parseInputs = ["", "2024-02-29 13:45:06", "2024-02-29T13:45", "2023-02-29 00:00:00", "2024-02-30 12:00:00", "2024-01-01T24:00:00", "2024-01-01 23:60:00", "2024-01-01 23:59:60", "2024-01-01 12:00:00Z", "  2024-01-01 12:00  ", "0000-01-01 00:00:00", "0001-01-01 00:00:00", "9999-12-31 23:59:59", "2024-13-01 00:00:00", "2024-00-10 00:00:00", "2024-1-1 1:1:1", "2024/01/01 12:00:00", "2024-01-01 12:00:00.123", "2026-03-08 02:30:00", "2026-11-01 01:30:00"];
  const parse = parseInputs.map((input) => {
    const parsed = dtp.parseLocalDateTime(input);
    return { input, parsed: fields(parsed), formatted: parsed ? dtp.formatLocalDateTime(parsed) : null };
  });
  const unix = [];
  for (const zone of TZS) {
    for (const text of ["2024-01-15 12:34:56", "2026-03-08 02:30:00", "2026-03-08 03:30:00", "2026-11-01 01:30:00", "2026-11-07 08:09:10", "1970-01-01 00:00:00", "2000-02-29 23:59:59"]) {
      const value = dtp.parseLocalDateTime(text);
      withZone(zone, () => {
        let seconds = null;
        let error = null;
        try {
          seconds = dtp.calendarDateTimeToUnixSeconds(value);
        } catch (e) {
          error = e?.name ?? "Error";
        }
        unix.push({ zone, text, seconds, valid: dtp.isValidLocalDateTime(value), error });
      });
    }
    for (const seconds of [0, 1705322096, 1772953800, 1793500000, 1793500000.9, -1, -86400.5]) {
      withZone(zone, () => unix.push({ zone, fromSeconds: seconds, value: dtp.formatLocalDateTime(dtp.unixSecondsToCalendarDateTime(seconds)) }));
    }
  }
  return { parse, unix, calendar: calendarFixture() };
}

function calendarFixture() {
  const script = sfcScript("components/ui/date-time-picker/DateTimePicker.vue");
  const decl = (name) => sfcDeclaration(script, name, "DateTimePicker.vue");
  const props = { min: null, max: null, disabled: false };
  const state = { calendarFocus: { value: null }, draft: { value: null }, visibleMonth: { value: null } };
  const scope = { ...intlDate, ...dtp, props, ...state, twoDigits: (v) => String(v).padStart(2, "0") };
  for (const name of ["daysBetween", "buildCalendarWeeks", "calendarWeekDays", "formatMonth", "isCalendarDateSelectable", "isWithinRange", "isSameDay", "calendarFocusForMonth", "calendarDayValue", "showPreviousMonth", "showNextMonth", "isOutsideVisibleMonth"]) {
    scope[name] = evalSfcDeclaration(decl(name), name, scope, "DateTimePicker.vue");
  }
  const day = (v) => dtp.formatLocalDateTime(v).slice(0, 10);
  const months = ["2024-02-01 00:00:00", "2026-11-07 08:09:10", "2026-03-01 00:00:00", "2015-02-01 00:00:00", "2021-08-31 10:00:00", "1999-12-31 23:59:59", "2027-01-15 12:00:00"];
  const weeks = [];
  for (const locale of ["en", "en-GB", "zh-CN", "de"]) {
    for (const m of months) {
      const month = dtp.parseLocalDateTime(m);
      weeks.push({ locale, month: m, heading: scope.formatMonth(month, locale), weekDays: scope.calendarWeekDays(locale), weeks: scope.buildCalendarWeeks(month, locale).map((w) => w.map(day)) });
    }
  }
  const navigation = [];
  for (const start of ["2026-01-31 10:20:30", "2026-12-15 00:00:00", "2024-03-31 23:59:59"]) {
    for (const dir of ["previous", "next"]) {
      props.min = null;
      props.max = null;
      state.visibleMonth.value = intlDate.startOfMonth(dtp.parseLocalDateTime(start));
      state.calendarFocus.value = dtp.parseLocalDateTime(start);
      state.draft.value = null;
      (dir === "next" ? scope.showNextMonth : scope.showPreviousMonth)();
      navigation.push({ start, direction: dir, visibleMonth: dtp.formatLocalDateTime(state.visibleMonth.value), focus: state.calendarFocus.value ? dtp.formatLocalDateTime(state.calendarFocus.value) : null });
    }
  }
  const focus = [];
  const ranges = [
    [null, null],
    ["2026-02-10 08:00:00", null],
    [null, "2026-02-05 18:00:00"],
    ["2026-02-10 08:00:00", "2026-02-20 18:00:00"],
    ["2026-04-01 00:00:00", null],
    [null, "2025-12-31 23:59:59"],
  ];
  for (const [min, max] of ranges) {
    for (const preferred of ["2026-01-31 10:00:00", "2026-02-15 10:00:00", "2026-02-01 00:00:00"]) {
      props.min = min ? fields(dtp.parseLocalDateTime(min)) : null;
      props.max = max ? fields(dtp.parseLocalDateTime(max)) : null;
      const month = dtp.parseLocalDateTime("2026-02-01 00:00:00");
      const pref = dtp.parseLocalDateTime(preferred);
      const result = scope.calendarFocusForMonth(month, pref);
      const selectable = ["2026-02-01 12:00:00", "2026-02-05 12:00:00", "2026-02-10 00:00:00", "2026-02-20 23:00:00", "2026-02-21 00:00:00"].map((d) => ({ day: d, selectable: scope.isCalendarDateSelectable(dtp.parseLocalDateTime(d)), withinRange: scope.isWithinRange(dtp.parseLocalDateTime(d)) }));
      focus.push({ min, max, month: "2026-02-01 00:00:00", preferred, focus: result ? dtp.formatLocalDateTime(result) : null, selectable });
    }
  }
  props.min = null;
  props.max = null;
  return {
    weeks,
    navigation,
    focus,
    sfcSourceHashes: Object.fromEntries(["selectDate", "onCalendarDayKeydown", "updateTimeInput", "normalizeTimeInput", "setDraft", "applyDraft", "beginDraft", "resetDraft", "updateTextInput", "normalizeTextInput", "requestClose", "validationMessage", "canApply", "triggerText"].map((n) => [`DateTimePicker.vue#${n}`, sha256(decl(n))])),
  };
}

// ---------------------------------------------------------------------------------------------
// Fonts, editor zoom, UI zoom (Task 3) and SQL variable syntax (Task 4)
// ---------------------------------------------------------------------------------------------
async function fontFixture() {
  const fonts = await importVue("lib/app/appFonts.ts");
  const options = await importVue("lib/app/fontFamilyOptions.ts");
  const system = [[], ["Menlo", "Monaco", "Fira Code"], ["O'Brien Sans", "Back\\Slash", "PingFang SC"], ["Menlo", "Menlo"]];
  const builds = [];
  for (const sys of system) {
    for (const [selected, leading] of [
      [[], []],
      [["'Custom', monospace"], []],
      [[fonts.FONT_FAMILIES[0].value, ""], []],
      [[], [fonts.DEFAULT_UI_FONT_FAMILY, fonts.SYSTEM_UI_FONT_FAMILY]],
      [["'Menlo', monospace"], [fonts.DEFAULT_DATA_GRID_FONT_FAMILY]],
    ]) {
      builds.push({ system: sys, selected, leading, options: options.buildFontFamilyOptions(sys, selected, leading) });
    }
  }
  const values = [...fonts.FONT_FAMILIES.map((f) => f.value), fonts.DEFAULT_UI_FONT_FAMILY, fonts.DEFAULT_DATA_GRID_FONT_FAMILY, fonts.SYSTEM_UI_FONT_FAMILY, "'Menlo', monospace", "\"Inter\", sans-serif", "Menlo", "  Menlo  ", "'O\\'Brien Sans', monospace", "", "   ", "Fira Code, monospace", "'JetBrains Mono'"];
  return {
    constants: {
      DEFAULT_UI_FONT_FAMILY: fonts.DEFAULT_UI_FONT_FAMILY,
      DEFAULT_DATA_GRID_FONT_FAMILY: fonts.DEFAULT_DATA_GRID_FONT_FAMILY,
      SYSTEM_UI_FONT_FAMILY: fonts.SYSTEM_UI_FONT_FAMILY,
      FONT_FAMILIES: fonts.FONT_FAMILIES.map((f) => ({ ...f })),
    },
    build: builds,
    values: values.map((value) => ({
      value,
      display: options.displayFontFamily(value),
      isPreset: options.isPresetFontFamily(value),
      readable: fonts.readableFontFamily(value),
      customInput: fonts.normalizeCustomFontFamilyInput(value),
    })),
    cssFontFamilyForName: ["Menlo", "O'Brien", "Back\\Slash", "", " spaced "].map((name) => ({ name, css: fonts.cssFontFamilyForName(name) })),
  };
}

async function zoomFixture() {
  const zoom = await importVue("lib/editor/editorZoom.ts");
  const appScript = sfcScript("App.vue");
  const step = (scale) => store.normalizeEditorSettings({ uiScale: scale }).uiScale;
  const uiZoom = [];
  for (const current of [0.7, 0.75, 0.8, 0.9, 1, 1.1, 1.2, 1.25, 1.5, 1.9, 1.95, 2]) {
    uiZoom.push({ current, zoomIn: step(current + 0.1), zoomOut: step(current - 0.1), reset: step(1), toast: `${Math.round(step(current + 0.1) * 100)}%` });
  }
  // Chained presses, as App.vue applies them (each step reads the stored, normalised value).
  const chains = [];
  for (const [start, presses] of [
    [1, ["in", "in", "in", "in", "in", "in", "in", "in", "in", "in", "in", "in"]],
    [1, ["out", "out", "out", "out", "out"]],
    [1.25, ["out", "in", "reset", "in"]],
  ]) {
    let scale = start;
    const trail = [];
    for (const p of presses) {
      scale = p === "reset" ? step(1) : step(scale + (p === "in" ? 0.1 : -0.1));
      trail.push(scale);
    }
    chains.push({ start, presses, scales: trail });
  }
  return {
    uiZoom,
    uiZoomChains: chains,
    editorZoom: {
      min: zoom.EDITOR_MIN_FONT_SIZE,
      max: zoom.EDITOR_MAX_FONT_SIZE,
      clamp: [5, 9.999, 10, 13, 13.333333, 24, 24.004, 30].map((value) => ({ value, result: zoom.clampEditorFontSize(value) })),
      wheel: [13, 10, 24, 16.5].flatMap((current) => [-1000, -120, -10, -1, 0, 1, 10, 120, 1000].map((deltaY) => ({ current, deltaY, result: zoom.fontSizeFromWheelDelta(current, deltaY) }))),
      gesture: [13, 20].flatMap((start) => [0.1, 0.5, 1, 1.13, 2, 5].map((scale) => ({ start, scale, result: zoom.fontSizeFromGestureScale(start, scale) }))),
    },
    sfcSourceHashes: Object.fromEntries(["setGlobalUiScale", "showUiScaleToast", "zoomInUi", "zoomOutUi", "resetUiZoom", "applyUiScale"].map((n) => [`App.vue#${n}`, sha256(sfcDeclaration(appScript, n, "App.vue"))])),
  };
}

async function variableSyntaxFixture() {
  const vs = await importVue("lib/sql/sqlVariableSyntax.ts");
  const overrides = [undefined, {}, { mysql: { shell: false } }, { mysql: { sqlserver: false, atSet: false }, postgres: { positional: false, named: false, shell: false, mybatis: false, sqlserver: false, atSet: false } }, { mysql: { shell: "false" } }];
  const resolve = [];
  for (const o of overrides) for (const db of [undefined, "mysql", "postgres", "sqlserver"]) for (const enabled of [true, false]) {
    const toggles = vs.resolveSqlVariableSyntaxToggles(o, db, enabled);
    resolve.push({ overrides: o ?? null, dbType: db ?? null, enabled, toggles, enabledSyntaxes: vs.enabledSqlParameterSyntaxes(toggles) });
  }
  const normalize = [null, "x", [], {}, { mysql: { shell: false } }, { mysql: { shell: true } }, { mysql: { shell: false, unknownKey: false, atSet: false }, pg: [], oracle: null, sqlite: { named: 0 } }].map((value) => ({ value, result: vs.normalizeSqlVariableSyntaxOverrides(value) }));
  return {
    keys: [...vs.SQL_VARIABLE_SYNTAX_KEYS],
    tokens: { ...vs.SQL_VARIABLE_SYNTAX_TOKENS },
    defaults: { ...vs.DEFAULT_SQL_VARIABLE_SYNTAX_TOGGLES },
    databaseTypes: [...vs.SQL_VARIABLE_SYNTAX_DATABASE_TYPES],
    normalize,
    resolve,
  };
}

// ---------------------------------------------------------------------------------------------

export async function buildFixture() {
  const harvested = await runSpecs(SPECS, { before: () => intlDate.resetLocalTimeZone() });
  return {
    generatedBy: SCRIPT,
    platform: PLATFORM,
    defaults: DEFAULTS,
    normalize: normalizeFixture(),
    ...desktopFixture(),
    ...draftFixture(),
    ...sdFixture(),
    fieldHelpers: await fieldHelpersFixture(),
    datePicker: datePickerFixture(),
    fontOptions: await fontFixture(),
    zoom: await zoomFixture(),
    sqlVariableSyntax: await variableSyntaxFixture(),
    harvest: harvested,
  };
}

const isMain = process.argv[1] && process.argv[1].endsWith("settings-parity.mjs");
if (isMain) writeOrCheck(OUTPUT, await buildFixture(), SCRIPT);
