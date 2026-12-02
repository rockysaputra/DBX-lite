//! The settings page's Apply draft: `EditorSettingsDialog.vue`'s `editX` refs, `hasChanges`,
//! `hasApplyBlocker`, `resetDefaultsForTab` and `persistSettings` (`SD:1556-1615`, `:1661-1787`),
//! over `lib/settings/editorSettingsDraft.ts` (`EDITOR_SETTINGS_DRAFT_KEYS`,
//! `editorSettingsPatchFromDraft`).
//!
//! The draft holds the settings when the page opened (one editor record, one desktop record) and
//! the values the controls changed. [`SettingsDraft::commit`] is pure: it returns what Apply
//! writes and the side effects to run; the page saves it off the UI thread and then
//! [`SettingsDraft::rebase`]s.
//!
//! Per-tab hooks: Tasks that own a tab register extra reset work with
//! [`SettingsDraft::on_reset`] (Shortcuts, Formatter, Snippets) and raise or clear their
//! [`ApplyBlocker`] with [`SettingsDraft::set_blocker`].

use dbx_core::storage::DesktopSettings;
use serde_json::{Map, Value};

use super::editor::{clamp_external_sql_editor_max_mb, normalize_desktop_settings, EditorSettingsView};
use super::fields::SettingsStoreKind;
use super::normalize::{self, js_number_of};
use super::reset::{self, ResetTarget};
use crate::query::rules::{normalize_page_size_setting, normalize_query_result_max_rows};
use crate::workspace::settings_page::SettingsCategory;

/// `EDITOR_SETTINGS_DRAFT_KEYS` (`lib/settings/editorSettingsDraft.ts:9`), in order: the editor keys
/// Apply writes. Keys outside it (for example `compactTabTitle`) are never written by Apply.
pub const EDITOR_SETTINGS_DRAFT_KEYS: [&str; 106] = [
    "fontFamily",
    "fontSize",
    "tableFontFamily",
    "uiFontFamily",
    "uiScale",
    "theme",
    "backgroundImage",
    "customThemes",
    "activeCustomThemeId",
    "executeMode",
    "executeAllOnBlankLine",
    "showExecutionTargetPicker",
    "showStatementRunButtons",
    "showLineNumbers",
    "showCurrentStatementFrame",
    "showInsertValueHints",
    "autoAliasTables",
    "insertSpaceAfterCompletion",
    "sortCompletionColumnsAlphabetically",
    "selectFirstCompletionOnOpen",
    "wordWrap",
    "vimModeEnabled",
    "autoCloseBrackets",
    "sqlSemanticDiagnosticsMode",
    "confirmDangerousSqlExecution",
    "confirmUnsavedSqlClose",
    "appCloseUnsavedTabsMode",
    "savedSqlOpenTargetMode",
    "appLayout",
    "tabLayout",
    "tabPlacement",
    "tabGroupMode",
    "tabSortMode",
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
    "pageSize",
    "tableOpenPageSize",
    "queryResultMaxRowsEnabled",
    "queryResultMaxRows",
    "externalSqlEditorMaxMb",
    "infiniteScroll",
    "regexMaxMatchCount",
    "autoCalculateTotalRows",
    "flatteningMultiLineText",
    "dataGridShowWhitespace",
    "tableColumnTemplateFields",
    "shortcuts",
    "sqlFormatter",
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
    "showTableDdlHoverPreview",
    "updateNotificationsEnabled",
    "sidebarObjectInfoMode",
    "sidebarAllowHorizontalScroll",
    "sidebarShowTooltips",
    "sidebarIndent",
    "sidebarFontSize",
    "sidebarHiddenTablePrefixes",
    "sidebarCopyTableNameSeparator",
    "sidebarCopyTableNameIncludeSchema",
    "redisKeyTemplates",
    "exportBatchSize",
    "csvQuoteMode",
    "exportRowLimitEnabled",
    "exportRowLimit",
    "queryExportKeysetOptimizationEnabled",
    "globalDateTimeDisplayFormat",
    "globalDateTimeExportFormat",
    "globalDateTimeImportFormat",
    "updateDownloadSource",
    "toolbarItems",
    "snippets",
    "sqlShortcuts",
    "sqlVariableSubstitutionEnabled",
    "sqlVariableSyntaxOverrides",
    "continueOnErrorOnBatch",
    "clickTableNavigationTarget",
    "completionTriggerMode",
    "defaultTransactionMode",
];

/// The desktop keys the settings page edits (`hasChanges`, `SD:1565-1578`).
pub const DESKTOP_DRAFT_KEYS: [&str; 8] = [
    "show_tray_icon",
    "quit_on_close",
    "icon_theme",
    "debug_logging_enabled",
    "metadata_cache_max_memory_mb",
    "duckdb_worker_process_isolation",
    "duckdb_worker_max_processes",
    "sidebar_table_page_size",
];

/// What disables Apply (`hasApplyBlocker`, `SD:1556-1563`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ApplyBlocker {
    /// `hasBlockingShortcutConflicts` (Task 2 raises it).
    ShortcutConflict,
    /// `!sqlFormatterConfigValid`; blocks only while the Formatter tab is active (Task 5 raises it).
    InvalidFormatterConfig,
    /// `hasBlockingQueryResultRowLimit`: the max-rows limit is on and below the page size. The draft
    /// keeps it up to date itself.
    QueryResultRowLimit,
}

/// The side effects of one Apply (`persistSettings`, `SD:1580-1615`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ApplyEffects {
    /// `sidebarObjectDisplay` changed: `connectionStore.refreshAllTree()`.
    pub refresh_tree: bool,
    /// Otherwise, `sidebar_table_page_size` changed: `refreshSidebarObjectPagination()`.
    pub refresh_pagination: bool,
    /// `shortcuts` or `sqlShortcuts` changed.
    pub rebind_shortcuts: bool,
    /// Some editor key changed (open views observe the `EditorSettingsView` global).
    pub reconfigure_editors: bool,
    /// The new `uiScale` when it changed.
    pub ui_scale: Option<f32>,
    /// A DuckDB worker setting changed; it takes effect after a restart.
    pub restart_hint: bool,
}

/// The last successful Apply's side effects, set as a global after its save finished. Views that
/// act on an Apply observe it (`cx.observe_global::<AppliedSettings>`): the sidebar refreshes its
/// tree or its pagination. Views that only read settings observe `EditorSettingsView` instead.
#[derive(Clone, Debug, Default)]
pub struct AppliedSettings {
    /// Bumped per Apply.
    pub revision: u64,
    pub effects: ApplyEffects,
}

impl gpui_kit::Global for AppliedSettings {}

/// `startupDuckDbWorkerProcessIsolation` / `startupDuckDbWorkerMaxProcesses`: the DuckDB worker
/// settings the app started with, captured the first time the settings page opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DuckDbStartup {
    pub isolation: bool,
    pub max_processes: usize,
}

impl gpui_kit::Global for DuckDbStartup {}

/// The desktop keys one Apply writes ([`SettingsDraft::desktop_patch`]).
#[derive(Clone, Debug, PartialEq)]
pub struct DesktopPatch {
    /// The desktop keys the draft changed, with their draft values.
    pub changes: Map<String, Value>,
    /// `desktopCloseBehaviorResetPending ? false : true`.
    pub close_action_prompted: bool,
}

impl DesktopPatch {
    /// `updateDesktopSettings({ ... })` over `current`: the changed keys, `close_action_prompted`,
    /// and the metadata cache size normalized (`normalizeMetadataCacheMemoryMb`).
    pub fn apply_to(&self, current: &DesktopSettings) -> DesktopSettings {
        let mut map = desktop_map(current);
        for (key, value) in &self.changes {
            map.insert(key.clone(), value.clone());
        }
        map.insert("close_action_prompted".into(), Value::Bool(self.close_action_prompted));
        let metadata =
            normalize::metadata_cache_memory_mb(map.get("metadata_cache_max_memory_mb").unwrap_or(&Value::Null));
        map.insert("metadata_cache_max_memory_mb".into(), Value::from(metadata));
        normalize_desktop_settings(Some(&Value::Object(map)))
    }
}

/// Extra reset work for a tab ([`SettingsDraft::on_reset`]).
pub type ResetHook = fn(&mut SettingsDraft);

/// The settings page's draft. See the module docs.
#[derive(Clone, Debug)]
pub struct SettingsDraft {
    base_editor: EditorSettingsView,
    base_desktop: DesktopSettings,
    editor_edits: Map<String, Value>,
    desktop_edits: Map<String, Value>,
    blockers: Vec<ApplyBlocker>,
    /// `desktopCloseBehaviorResetPending` (Appearance reset): Apply then writes
    /// `close_action_prompted: false`.
    close_behavior_reset_pending: bool,
    reset_hooks: Vec<(SettingsCategory, ResetHook)>,
    /// Bumped by every change (previews compare it to know when to refresh).
    revision: u64,
}

/// `JSON.stringify(a) === JSON.stringify(b)` for values that went through the same normalizer:
/// numbers compare by value (`1` and `1.0` are the same JSON text).
pub fn json_same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(a, b)| json_same(a, b)),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| json_same(v, w)))
        }
        _ => a == b,
    }
}

/// `normalizedDraftValue` (`editorSettingsDraft.ts:134`): the keys compared and written after a
/// normalizer.
pub fn normalized_draft_value(key: &str, value: &Value) -> Value {
    let number = |x: usize| super::editor::json_number(x as f64);
    match key {
        "pageSize" | "tableOpenPageSize" => number(normalize_page_size_setting(value)),
        "queryResultMaxRows" => number(normalize_query_result_max_rows(value)),
        "externalSqlEditorMaxMb" => super::editor::json_number(match js_number_of(value) {
            Some(v) if v.is_finite() => clamp_external_sql_editor_max_mb(v),
            _ => 64.,
        }),
        "completionTriggerMode" => Value::from(match value.as_str() {
            Some(mode @ ("manual" | "require-prefix")) => mode,
            _ => "positional",
        }),
        "redisKeyTemplates" => {
            Value::Array(normalize::redis_key_templates(Some(value)).into_iter().map(Value::String).collect())
        }
        "backgroundImage" => normalize::background_image(Some(value)),
        _ => value.clone(),
    }
}

fn is_draft_key(key: &str) -> bool {
    EDITOR_SETTINGS_DRAFT_KEYS.contains(&key)
}

fn desktop_map(settings: &DesktopSettings) -> Map<String, Value> {
    match serde_json::to_value(settings) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

/// `hasChanges` per desktop key: the worker count is compared normalized.
fn desktop_same(key: &str, a: &Value, b: &Value) -> bool {
    match key {
        "duckdb_worker_max_processes" => {
            normalize::duckdb_worker_max_processes(a) == normalize::duckdb_worker_max_processes(b)
        }
        _ => json_same(a, b),
    }
}

impl SettingsDraft {
    /// A draft over the applied editor settings and the loaded desktop settings.
    pub fn new(editor: &EditorSettingsView, desktop: &DesktopSettings) -> Self {
        let mut draft = SettingsDraft {
            base_editor: editor.clone(),
            base_desktop: desktop.clone(),
            editor_edits: Map::new(),
            desktop_edits: Map::new(),
            blockers: Vec::new(),
            close_behavior_reset_pending: false,
            reset_hooks: Vec::new(),
            revision: 0,
        };
        draft.refresh_row_limit_blocker();
        draft
    }

    /// The control's value: the draft, else the base value as the dialog reads it
    /// ([`EditorSettingsView::normalized`] / the desktop field).
    pub fn get(&self, store: SettingsStoreKind, key: &str) -> Value {
        match store {
            SettingsStoreKind::Editor => {
                self.editor_edits.get(key).cloned().unwrap_or_else(|| self.base_editor.normalized(key))
            }
            SettingsStoreKind::Desktop => self
                .desktop_edits
                .get(key)
                .cloned()
                .unwrap_or_else(|| desktop_map(&self.base_desktop).remove(key).unwrap_or(Value::Null)),
        }
    }

    /// Sets a control's value (draft only).
    pub fn set(&mut self, store: SettingsStoreKind, key: &str, value: Value) {
        match store {
            SettingsStoreKind::Editor => self.editor_edits.insert(key.to_string(), value),
            SettingsStoreKind::Desktop => self.desktop_edits.insert(key.to_string(), value),
        };
        self.refresh_row_limit_blocker();
    }

    /// [`Self::get`] for an editor key.
    pub fn value(&self, key: &str) -> Value {
        self.get(SettingsStoreKind::Editor, key)
    }

    /// An editor key read as a switch (JS truthiness).
    pub fn bool(&self, key: &str) -> bool {
        super::editor::js_truthy(&self.value(key))
    }

    /// An editor key as text (a string as is, anything else as JSON).
    pub fn text(&self, key: &str) -> String {
        match self.value(key) {
            Value::String(s) => s,
            other => other.to_string(),
        }
    }

    /// [`Self::set`] for an editor key.
    pub fn set_editor(&mut self, key: &str, value: Value) {
        self.set(SettingsStoreKind::Editor, key, value);
    }

    fn editor_key_changed(&self, key: &str) -> bool {
        self.editor_edits.get(key).is_some_and(|edit| {
            !json_same(
                &normalized_draft_value(key, edit),
                &normalized_draft_value(key, &self.base_editor.normalized(key)),
            )
        })
    }

    fn desktop_key_changed(&self, key: &str) -> bool {
        let base = desktop_map(&self.base_desktop);
        self.desktop_edits.get(key).is_some_and(|edit| !desktop_same(key, edit, base.get(key).unwrap_or(&Value::Null)))
    }

    /// `hasChanges()`: a draft key or a desktop key differs from the base.
    pub fn has_changes(&self) -> bool {
        !self.changed_keys().is_empty()
    }

    /// The keys that differ from the base: editor keys in `EDITOR_SETTINGS_DRAFT_KEYS` order, then
    /// desktop keys.
    pub fn changed_keys(&self) -> Vec<(SettingsStoreKind, String)> {
        let editor = EDITOR_SETTINGS_DRAFT_KEYS
            .iter()
            .filter(|key| self.editor_key_changed(key))
            .map(|key| (SettingsStoreKind::Editor, key.to_string()));
        let desktop = DESKTOP_DRAFT_KEYS
            .iter()
            .filter(|key| self.desktop_key_changed(key))
            .map(|key| (SettingsStoreKind::Desktop, key.to_string()));
        editor.chain(desktop).collect()
    }

    /// `editorSettingsPatchFromDraft(draft, base)`: each changed draft key with its
    /// `normalizedDraftValue`.
    pub fn patch(&self) -> Map<String, Value> {
        EDITOR_SETTINGS_DRAFT_KEYS
            .iter()
            .filter(|key| self.editor_key_changed(key))
            .map(|key| (key.to_string(), normalized_draft_value(key, &self.editor_edits[*key])))
            .collect()
    }

    /// Registers extra work for Reset Defaults on `tab`, run after the tab's reset list
    /// (Shortcuts, Formatter and Snippets plug in here).
    pub fn on_reset(&mut self, tab: SettingsCategory, hook: ResetHook) {
        self.reset_hooks.push((tab, hook));
    }

    /// `resetDefaultsForTab(tab)`: the tab's reset list, then its hooks. The draft changes only.
    pub fn reset_tab(&mut self, tab: SettingsCategory) {
        let platform = self.base_editor.platform();
        for entry in reset::entries(tab) {
            match entry.target {
                // Dialog refs outside the Apply draft (`editSqlSemanticDiagnosticsEnabled` follows the mode).
                ResetTarget::Editor(key) if !is_draft_key(key) => {}
                ResetTarget::Editor(key) => self.set_editor(key, reset::editor_value(key, platform)),
                ResetTarget::Desktop(key) => self.set(SettingsStoreKind::Desktop, key, reset::desktop_value(key)),
                ResetTarget::Dialog("desktopCloseBehaviorResetPending") => self.close_behavior_reset_pending = true,
                ResetTarget::Dialog("sqlFormatterConfigValid") => {
                    self.set_blocker(ApplyBlocker::InvalidFormatterConfig, false)
                }
                ResetTarget::Dialog(_) => {}
            }
        }
        let hooks: Vec<ResetHook> = self.reset_hooks.iter().filter(|(t, _)| *t == tab).map(|(_, h)| *h).collect();
        for hook in hooks {
            hook(self);
        }
        self.refresh_row_limit_blocker();
    }

    /// Raises or clears a blocker.
    pub fn set_blocker(&mut self, blocker: ApplyBlocker, on: bool) {
        self.blockers.retain(|b| *b != blocker);
        if on {
            self.blockers.push(blocker);
        }
    }

    pub fn blockers(&self) -> &[ApplyBlocker] {
        &self.blockers
    }

    /// `hasApplyBlocker` with `active` as the shown tab (the formatter blocker counts only there).
    pub fn blocks_apply(&self, active: SettingsCategory) -> bool {
        self.blockers
            .iter()
            .any(|b| *b != ApplyBlocker::InvalidFormatterConfig || active == SettingsCategory::Formatter)
    }

    /// After every change: recomputes `hasBlockingQueryResultRowLimit`
    /// (`editQueryResultMaxRowsEnabled && editQueryResultMaxRows < editPageSize`) and bumps the
    /// revision.
    fn refresh_row_limit_blocker(&mut self) {
        let number = |v: Value| js_number_of(&v).unwrap_or(f64::NAN);
        let blocked = self.bool("queryResultMaxRowsEnabled")
            && number(self.value("queryResultMaxRows")) < number(self.value("pageSize"));
        self.set_blocker(ApplyBlocker::QueryResultRowLimit, blocked);
        self.revision += 1;
    }

    /// Changes with every edit, reset, rebase or follow of the applied settings.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The draft as editor settings (base plus every edit): what previews show.
    pub fn view(&self) -> EditorSettingsView {
        let mut view = self.base_editor.clone();
        for (key, value) in &self.editor_edits {
            view.set_raw(key, value.clone());
        }
        // The dialog's diagnostics switch shows the mode's flag (`sqlSemanticDiagnosticsEnabledForMode`).
        if self.editor_edits.contains_key("sqlSemanticDiagnosticsMode") {
            let enabled = view.sql_semantic_diagnostics_enabled();
            view.set_raw("sqlSemanticDiagnosticsEnabled", Value::Bool(enabled));
        }
        view
    }

    /// The applied editor settings the draft started from.
    pub fn base_editor(&self) -> &EditorSettingsView {
        &self.base_editor
    }

    /// The loaded desktop settings the draft started from.
    pub fn base_desktop(&self) -> &DesktopSettings {
        &self.base_desktop
    }

    /// The desktop settings with the draft applied (normalized).
    pub fn desktop(&self) -> DesktopSettings {
        let mut map = desktop_map(&self.base_desktop);
        for (key, value) in &self.desktop_edits {
            map.insert(key.clone(), value.clone());
        }
        normalize_desktop_settings(Some(&Value::Object(map)))
    }

    /// `duckDbWorkerSettingsRequireRestart` against the values captured when the app started.
    pub fn duckdb_restart_required(&self, startup_isolation: bool, startup_max_processes: usize) -> bool {
        let isolation = self.get(SettingsStoreKind::Desktop, "duckdb_worker_process_isolation");
        let max = self.get(SettingsStoreKind::Desktop, "duckdb_worker_max_processes");
        isolation != Value::Bool(startup_isolation)
            || normalize::duckdb_worker_max_processes(&max) != startup_max_processes
    }

    /// What Apply writes (`persistSettings`) over the draft's own base, without writing it. See
    /// [`Self::commit_onto`] and [`Self::desktop_patch`].
    pub fn commit(&self) -> (EditorSettingsView, DesktopSettings, ApplyEffects) {
        let (editor, effects) = self.commit_onto(&self.base_editor);
        (editor, self.desktop_patch().apply_to(&self.base_desktop), effects)
    }

    /// The desktop half of Apply. Vue's `persistSettings` calls `updateDesktopSettings` on every
    /// Apply (`SD:1596-1606`) with `close_action_prompted: !desktopCloseBehaviorResetPending`; the
    /// patch merges onto the record current at save time, so a key changed elsewhere since the
    /// page opened is kept unless the draft changed it.
    pub fn desktop_patch(&self) -> DesktopPatch {
        let changes = DESKTOP_DRAFT_KEYS
            .iter()
            .filter(|key| self.desktop_key_changed(key))
            .map(|key| (key.to_string(), self.desktop_edits[*key].clone()))
            .collect();
        DesktopPatch { changes, close_action_prompted: !self.close_behavior_reset_pending }
    }

    /// What Apply writes, merged onto `current` (the live `EditorSettingsView`): Vue's
    /// `updateEditorSettings` → `applyEditorSettingsPatch` merges the patch into the live store
    /// (`settingsStore.ts:2356-2364`), so keys saved at once while the page was open (zoom, the
    /// wrench font, grid toggles) keep their current value. Unknown stored keys are kept.
    pub fn commit_onto(&self, current: &EditorSettingsView) -> (EditorSettingsView, ApplyEffects) {
        let patch = self.patch();
        let mut editor = current.clone();
        for (key, value) in &patch {
            editor.set_raw(key, value.clone());
        }
        // `applyEditorSettingsPatch` keeps the store normalized: the Navigation and Data keys are
        // written as `normalizeEditorSettings` reads them.
        for key in patch.keys() {
            if let Some(value) = normalize::value(editor.raw(), key) {
                editor.set_raw(key, value);
            }
        }
        // Without the version stamp `normalizeEditorSettings` ignores a stored "all".
        if patch.contains_key("executeMode")
            && editor.raw().get("executeModeDefaultVersion").and_then(Value::as_f64).unwrap_or(0.) < 1.
        {
            editor.set_raw("executeModeDefaultVersion", Value::from(1));
        }
        if patch.contains_key("sqlSemanticDiagnosticsMode") {
            let enabled = editor.sql_semantic_diagnostics_enabled();
            editor.set_raw("sqlSemanticDiagnosticsEnabled", Value::Bool(enabled));
        }
        // `updateEditorSettings` syncs `customThemeColors` to the active custom theme.
        if patch.contains_key("customThemes") || patch.contains_key("activeCustomThemeId") {
            let colors = editor.active_custom_theme_colors();
            editor.set_raw("customThemeColors", Value::Object(colors));
        }

        let desktop_changed: Vec<&str> =
            DESKTOP_DRAFT_KEYS.iter().copied().filter(|key| self.desktop_key_changed(key)).collect();
        let effects = ApplyEffects {
            refresh_tree: patch.contains_key("sidebarObjectDisplay"),
            refresh_pagination: !patch.contains_key("sidebarObjectDisplay")
                && desktop_changed.contains(&"sidebar_table_page_size"),
            rebind_shortcuts: patch.contains_key("shortcuts") || patch.contains_key("sqlShortcuts"),
            reconfigure_editors: !patch.is_empty(),
            ui_scale: patch.contains_key("uiScale").then(|| editor.ui_scale()),
            restart_hint: desktop_changed
                .iter()
                .any(|key| matches!(*key, "duckdb_worker_process_isolation" | "duckdb_worker_max_processes")),
        };
        (editor, effects)
    }

    /// The desktop record finished loading (the page reads it off the foreground thread): it
    /// becomes the base; edits made meanwhile stay.
    pub fn set_base_desktop(&mut self, desktop: DesktopSettings) {
        self.base_desktop = desktop;
        self.refresh_row_limit_blocker();
    }

    /// After a successful Apply: the written settings become the base and the edits go.
    pub fn rebase(&mut self, editor: EditorSettingsView, desktop: DesktopSettings) {
        self.base_editor = editor;
        self.base_desktop = desktop;
        self.editor_edits.clear();
        self.desktop_edits.clear();
        self.close_behavior_reset_pending = false;
        self.refresh_row_limit_blocker();
    }

    /// A key the page saved at once, outside Apply (the SQL shortcuts' `commitSqlShortcuts`,
    /// `SD:1155-1166`): the saved value becomes the base and leaves the edits (Task 2).
    pub fn rebase_key(&mut self, key: &str, value: Value) {
        self.base_editor.set_raw(key, value);
        self.editor_edits.remove(key);
        self.refresh_row_limit_blocker();
    }

    /// The applied editor settings changed elsewhere while nothing is pending
    /// (`syncEditorSettingsDraftFromStore`, `SD:1499-1507`): follow them.
    pub fn follow_applied(&mut self, editor: &EditorSettingsView) {
        if !self.has_changes() {
            self.base_editor = editor.clone();
            self.editor_edits.clear();
            self.refresh_row_limit_blocker();
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::settings::editor::Platform;

    const CRATE: &str = env!("CARGO_MANIFEST_DIR");

    fn fixture() -> Value {
        let text = std::fs::read_to_string(format!("{CRATE}/tests/fixtures/settings-parity.json")).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    fn draft_over(stored: Value) -> SettingsDraft {
        SettingsDraft::new(&EditorSettingsView::from_stored(Some(&stored), Platform::Mac), &DesktopSettings::default())
    }

    #[test]
    fn draft_keys_match_vue() {
        let fixture = fixture();
        let vue: Vec<&str> = fixture["draftKeys"].as_array().unwrap().iter().map(|k| k.as_str().unwrap()).collect();
        assert_eq!(EDITOR_SETTINGS_DRAFT_KEYS.to_vec(), vue);
    }

    /// `editorSettingsPatchFromDraft` over every recorded edit (`draftPatch`): the same keys change,
    /// with the same values; keys outside the draft (`compactTabTitle`) are not written.
    #[test]
    fn apply_writes_only_draft_changes() {
        let fixture = fixture();
        for case in fixture["draftPatch"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let mut draft = draft_over(json!({}));
            for (key, value) in case["edit"].as_object().unwrap() {
                // Our default page size is 200, Vue's 100 (owner decision, `docs/gpui/parity-gaps.md`):
                // an edit equal to Vue's default stands for one equal to ours.
                let value = match (key.as_str(), value) {
                    ("pageSize" | "tableOpenPageSize", Value::String(s)) if s == "100" => json!("200"),
                    ("pageSize" | "tableOpenPageSize", v) if v.as_f64() == Some(100.) => json!(200),
                    _ => value.clone(),
                };
                draft.set_editor(key, value);
            }
            let patch = draft.patch();
            let expected = case["patch"].as_object().unwrap();
            let mut ours: Vec<&String> = patch.keys().collect();
            let mut vue: Vec<&String> = expected.keys().collect();
            ours.sort();
            vue.sort();
            assert_eq!(ours, vue, "{name}");
            for (key, value) in expected {
                assert!(json_same(&patch[key], value), "{name}: {key} = {} not {value}", patch[key]);
            }
            assert_eq!(draft.has_changes(), case["changed"].as_bool().unwrap(), "{name}");
            let (written, desktop, _) = draft.commit();
            assert!(draft.desktop_patch().changes.is_empty(), "{name}");
            assert!(desktop.close_action_prompted, "{name}: every Apply writes close_action_prompted");
            // `normalizeEditorSettings` fills `compactTabTitle` in the live store, so Apply must
            // leave it as it was rather than leave it out.
            assert!(!patch.contains_key("compactTabTitle"), "{name}");
            assert_eq!(
                written.raw().get("compactTabTitle"),
                draft.base_editor().raw().get("compactTabTitle"),
                "{name}"
            );
        }
    }

    // Close without Apply (Focus 3) is covered at page level:
    // `settings_page::tests::close_without_apply_writes_nothing`.

    /// A2: Apply merges the patch onto the live settings (`applyEditorSettingsPatch`): a key saved
    /// at once while an edit was pending (⌘= → `uiScale`) keeps its new value.
    #[test]
    fn commit_onto_keeps_keys_changed_elsewhere() {
        let mut draft = draft_over(json!({ "uiScale": 1, "sidebarIndent": 20 }));
        draft.set_editor("sidebarIndent", json!(8));
        let mut live = draft.base_editor().clone();
        live.set_raw("uiScale", json!(1.1));
        live.set_raw("tableFontFamily", json!("Menlo"));
        let (written, effects) = draft.commit_onto(&live);
        assert_eq!(written.raw()["uiScale"], json!(1.1));
        assert_eq!(written.raw()["tableFontFamily"], json!("Menlo"));
        assert_eq!(written.raw()["sidebarIndent"], json!(8));
        assert_eq!(effects.ui_scale, None, "uiScale is not in the patch");
    }

    /// Every Apply writes the desktop record with `close_action_prompted: true` (`SD:1596-1606`),
    /// merged onto the record current at save time.
    #[test]
    fn desktop_written_on_every_apply() {
        let mut draft = draft_over(json!({}));
        draft.set_editor("sidebarIndent", json!(8));
        let current =
            DesktopSettings { quit_on_close: true, close_action_prompted: false, ..DesktopSettings::default() };
        let written = draft.desktop_patch().apply_to(&current);
        assert!(written.close_action_prompted);
        assert!(written.quit_on_close, "a key changed elsewhere is kept");
        draft.set(SettingsStoreKind::Desktop, "sidebar_table_page_size", json!(300));
        draft.reset_tab(SettingsCategory::Appearance);
        let written = draft.desktop_patch().apply_to(&current);
        assert!(!written.close_action_prompted, "the Appearance reset clears the prompt flag");
        assert_eq!(written.sidebar_table_page_size, 300);
    }

    #[test]
    fn unknown_keys_survive_apply() {
        let mut draft = draft_over(json!({ "futureField": { "x": 1 }, "compactTabTitle": true, "pageSize": 250 }));
        draft.set_editor("sidebarIndent", json!(20));
        let (written, _, effects) = draft.commit();
        assert_eq!(written.raw()["futureField"], json!({ "x": 1 }));
        assert_eq!(written.raw()["compactTabTitle"], json!(true));
        assert_eq!(written.raw()["pageSize"], json!(250));
        assert_eq!(written.raw()["sidebarIndent"], json!(20));
        assert!(effects.reconfigure_editors && !effects.refresh_tree);
    }

    #[test]
    fn reset_tab_changes_draft_only() {
        let applied = EditorSettingsView::from_stored(
            Some(
                &json!({ "sidebarIndent": 20, "sidebarObjectDisplay": "simple", "dataGridTypeColorSchemes": [{ "id": "s1", "name": "S", "colors": {} }], "activeDataGridTypeColorSchemeId": "s1", "sidebarConnectionSortMode": "asc" }),
            ),
            Platform::Mac,
        );
        let desktop = DesktopSettings { sidebar_table_page_size: 200, ..DesktopSettings::default() };
        let mut draft = SettingsDraft::new(&applied, &desktop);
        draft.reset_tab(SettingsCategory::Navigation);
        assert_eq!(draft.value("sidebarIndent"), json!(16));
        assert_eq!(draft.value("sidebarObjectDisplay"), json!("grouped"));
        assert_eq!(draft.get(SettingsStoreKind::Desktop, "sidebar_table_page_size"), json!(1000));
        // `sidebarConnectionSortMode` is not on the Navigation reset list.
        assert_eq!(draft.value("sidebarConnectionSortMode"), json!("asc"));
        assert!(draft.has_changes());
        // Nothing applied yet.
        assert_eq!(applied.normalized("sidebarIndent"), json!(20));
        assert_eq!(draft.base_desktop().sidebar_table_page_size, 200);

        // Data keeps the saved schemes, only the active id goes back to `auto`.
        draft.reset_tab(SettingsCategory::Data);
        assert_eq!(draft.value("activeDataGridTypeColorSchemeId"), json!("auto"));
        assert_eq!(draft.value("dataGridTypeColorSchemes").as_array().unwrap().len(), 1);

        // A registered hook runs after the list (Tasks 2, 5, 7).
        fn hook(draft: &mut SettingsDraft) {
            draft.set_editor("snippets", json!([]));
        }
        draft.on_reset(SettingsCategory::Snippets, hook);
        draft.reset_tab(SettingsCategory::Snippets);
        assert_eq!(draft.value("snippets"), json!([]));

        // The effects of applying the reset Navigation draft.
        let (_, written_desktop, effects) = draft.commit();
        assert!(effects.refresh_tree, "sidebarObjectDisplay changed");
        assert!(!effects.refresh_pagination, "refreshAllTree wins over the pagination refresh");
        assert_eq!(written_desktop.sidebar_table_page_size, 1000);
    }

    #[test]
    fn blocker_disables_apply() {
        let mut draft = draft_over(json!({}));
        assert!(!draft.blocks_apply(SettingsCategory::Data));
        draft.set_blocker(ApplyBlocker::ShortcutConflict, true);
        assert!(draft.blocks_apply(SettingsCategory::Shortcuts));
        draft.set_blocker(ApplyBlocker::ShortcutConflict, false);
        // The formatter blocker counts on the Formatter tab only.
        draft.set_blocker(ApplyBlocker::InvalidFormatterConfig, true);
        assert!(draft.blocks_apply(SettingsCategory::Formatter));
        assert!(!draft.blocks_apply(SettingsCategory::Data));
        draft.reset_tab(SettingsCategory::Formatter);
        assert!(!draft.blocks_apply(SettingsCategory::Formatter), "reset marks the config valid");
        // The row limit below the page size blocks, and is recomputed on every change.
        draft.set_editor("queryResultMaxRows", json!(50));
        assert!(draft.blocks_apply(SettingsCategory::Data));
        draft.set_editor("queryResultMaxRowsEnabled", json!(false));
        assert!(!draft.blocks_apply(SettingsCategory::Data));
    }

    #[test]
    fn desktop_keys_go_to_desktop_settings() {
        let mut draft = draft_over(json!({}));
        draft.set(SettingsStoreKind::Desktop, "sidebar_table_page_size", json!(500));
        draft.set(SettingsStoreKind::Desktop, "duckdb_worker_max_processes", json!(2.4));
        draft.set(SettingsStoreKind::Desktop, "metadata_cache_max_memory_mb", json!(4096));
        assert_eq!(
            draft.changed_keys(),
            vec![
                (SettingsStoreKind::Desktop, "metadata_cache_max_memory_mb".to_string()),
                (SettingsStoreKind::Desktop, "duckdb_worker_max_processes".to_string()),
                (SettingsStoreKind::Desktop, "sidebar_table_page_size".to_string()),
            ]
        );
        let (editor, desktop, effects) = draft.commit();
        assert_eq!(desktop.sidebar_table_page_size, 500);
        assert_eq!(desktop.duckdb_worker_max_processes, 2);
        // Above the hard maximum: the default (`normalizeMetadataCacheMemoryMb`).
        assert_eq!(desktop.metadata_cache_max_memory_mb, 64);
        assert!(desktop.close_action_prompted);
        // Desktop keys never land in the editor record.
        assert!(!editor.raw().contains_key("sidebar_table_page_size"));
        assert!(effects.refresh_pagination && effects.restart_hint && !effects.reconfigure_editors);
        // The worker count compares normalized: 4.2 is the stored 4.
        let mut same = draft_over(json!({}));
        same.set(SettingsStoreKind::Desktop, "duckdb_worker_max_processes", json!(4.2));
        assert!(!same.has_changes());
        assert!(same.duckdb_restart_required(true, 4));
        assert!(!same.duckdb_restart_required(false, 4));
    }
}
