//! The shortcut registry: `SHORTCUT_DEFINITIONS` of `lib/editor/shortcutRegistry.ts` (`SR:3`
//! `ShortcutActionId`, `SR:83-91` scope and definition, `SR:142-612` the 78 definitions, the
//! platform defaults `SR:102-127`). `tests/shortcut_parity.rs` checks the table against the
//! recorded registry and `settings-defaults.json`.

use serde_json::{Map, Value};

use crate::settings::editor::Platform;

/// `ShortcutScope`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ShortcutScope {
    Global,
    Editor,
    Grid,
    Search,
    Sidebar,
}

impl ShortcutScope {
    /// The Vue value (`"global"`, ...).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Editor => "editor",
            Self::Grid => "grid",
            Self::Search => "search",
            Self::Sidebar => "sidebar",
        }
    }

    /// `settings.shortcutScope{Global|Editor|Grid|Search|Sidebar}`.
    pub fn label_key(self) -> &'static str {
        match self {
            Self::Global => "settings.shortcutScopeGlobal",
            Self::Editor => "settings.shortcutScopeEditor",
            Self::Grid => "settings.shortcutScopeGrid",
            Self::Search => "settings.shortcutScopeSearch",
            Self::Sidebar => "settings.shortcutScopeSidebar",
        }
    }
}

/// `ShortcutDefinition`, with the platform defaults resolved (`shortcutDefaultForPlatform`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShortcutDef {
    pub id: &'static str,
    pub label_key: &'static str,
    pub scope: ShortcutScope,
    /// `defaultShortcut` as written in the registry (what the row's Reset writes, Ruling R3).
    pub default_shortcut: &'static str,
    pub default_mac: &'static str,
    pub default_other: &'static str,
    /// `inputKind: "modifier-only"` (`openDataInNewTab`).
    pub modifier_only: bool,
}

impl ShortcutDef {
    pub fn platform_default(&self, platform: Platform) -> &'static str {
        if platform.is_mac() {
            self.default_mac
        } else {
            self.default_other
        }
    }
}

const fn def(
    id: &'static str,
    label_key: &'static str,
    scope: ShortcutScope,
    default_shortcut: &'static str,
    default_mac: &'static str,
    default_other: &'static str,
    modifier_only: bool,
) -> ShortcutDef {
    ShortcutDef { id, label_key, scope, default_shortcut, default_mac, default_other, modifier_only }
}

/// `SHORTCUT_DEFINITIONS`, in registry order.
pub const DEFINITIONS: [ShortcutDef; 78] = [
    def(
        "executeSql",
        "settings.shortcutExecuteSql",
        ShortcutScope::Editor,
        "Mod+Enter",
        "Mod+Enter",
        "Mod+Enter",
        false,
    ),
    def(
        "executeSqlInNewResultTab",
        "settings.shortcutExecuteSqlInNewResultTab",
        ShortcutScope::Editor,
        "Mod+\\",
        "Mod+\\",
        "Mod+\\",
        false,
    ),
    def("explainSql", "toolbar.explainPlan", ShortcutScope::Editor, "Mod+E", "Mod+E", "Mod+E", false),
    def(
        "formatSql",
        "settings.shortcutFormatSql",
        ShortcutScope::Editor,
        "Shift+Mod+F",
        "Shift+Mod+F",
        "Shift+Mod+F",
        false,
    ),
    def(
        "expandSelectStar",
        "settings.shortcutExpandSelectStar",
        ShortcutScope::Editor,
        "Mod+Shift+X",
        "Mod+Shift+X",
        "Mod+Shift+X",
        false,
    ),
    def(
        "toggleLineComment",
        "settings.shortcutToggleLineComment",
        ShortcutScope::Editor,
        "Mod+/",
        "Mod+/",
        "Mod+/",
        false,
    ),
    def(
        "toggleBlockComment",
        "settings.shortcutToggleBlockComment",
        ShortcutScope::Editor,
        "Shift+Alt+A",
        "Shift+Alt+A",
        "Shift+Alt+A",
        false,
    ),
    def("saveSql", "settings.shortcutSaveSql", ShortcutScope::Editor, "Mod+S", "Mod+S", "Mod+S", false),
    def("acceptCompletion", "settings.shortcutAcceptCompletion", ShortcutScope::Editor, "Tab", "Tab", "Tab", false),
    def(
        "triggerCompletion",
        "settings.shortcutTriggerCompletion",
        ShortcutScope::Editor,
        "Alt+/",
        "Alt+/",
        "Alt+/",
        false,
    ),
    def("indentMore", "settings.shortcutIndentMore", ShortcutScope::Editor, "", "", "", false),
    def(
        "indentLess",
        "settings.shortcutIndentLess",
        ShortcutScope::Editor,
        "Shift+Tab",
        "Shift+Tab",
        "Shift+Tab",
        false,
    ),
    def(
        "insertLineBelow",
        "settings.shortcutInsertLineBelow",
        ShortcutScope::Editor,
        "Shift+Enter",
        "Shift+Enter",
        "Shift+Enter",
        false,
    ),
    def("joinLines", "settings.shortcutJoinLines", ShortcutScope::Editor, "Mod+J", "Mod+J", "Mod+J", false),
    def("duplicateLine", "settings.shortcutDuplicateLine", ShortcutScope::Editor, "Mod+D", "Mod+D", "Mod+D", false),
    def(
        "deleteLine",
        "settings.shortcutDeleteLine",
        ShortcutScope::Editor,
        "Shift+Mod+K",
        "Shift+Mod+K",
        "Shift+Mod+K",
        false,
    ),
    def(
        "moveLineUp",
        "settings.shortcutMoveLineUp",
        ShortcutScope::Editor,
        "Alt+ArrowUp",
        "Alt+ArrowUp",
        "Alt+ArrowUp",
        false,
    ),
    def(
        "moveLineDown",
        "settings.shortcutMoveLineDown",
        ShortcutScope::Editor,
        "Alt+ArrowDown",
        "Alt+ArrowDown",
        "Alt+ArrowDown",
        false,
    ),
    def(
        "copyLineUp",
        "settings.shortcutCopyLineUp",
        ShortcutScope::Editor,
        "Shift+Alt+ArrowUp",
        "Shift+Alt+ArrowUp",
        "Shift+Alt+ArrowUp",
        false,
    ),
    def(
        "copyLineDown",
        "settings.shortcutCopyLineDown",
        ShortcutScope::Editor,
        "Shift+Alt+ArrowDown",
        "Shift+Alt+ArrowDown",
        "Shift+Alt+ArrowDown",
        false,
    ),
    def("undo", "settings.shortcutUndo", ShortcutScope::Editor, "Mod+Z", "Mod+Z", "Mod+Z", false),
    def("redo", "settings.shortcutRedo", ShortcutScope::Editor, "Shift+Mod+Z", "Shift+Mod+Z", "Shift+Mod+Z", false),
    def("selectAll", "settings.shortcutSelectAll", ShortcutScope::Editor, "Mod+A", "Mod+A", "Mod+A", false),
    def("extendSelection", "settings.shortcutExtendSelection", ShortcutScope::Editor, "Alt+W", "Alt+W", "Alt+W", false),
    def(
        "addNextSelectionOccurrence",
        "settings.shortcutAddNextSelectionOccurrence",
        ShortcutScope::Editor,
        "Ctrl+G",
        "Ctrl+G",
        "Alt+J",
        false,
    ),
    def(
        "selectAllSelectionOccurrences",
        "settings.shortcutSelectAllSelectionOccurrences",
        ShortcutScope::Editor,
        "Ctrl+Mod+G",
        "Ctrl+Mod+G",
        "Ctrl+Alt+Shift+J",
        false,
    ),
    def(
        "uppercaseSelection",
        "settings.shortcutUppercaseSelection",
        ShortcutScope::Editor,
        "Shift+Alt+U",
        "Shift+Alt+U",
        "Shift+Alt+U",
        false,
    ),
    def(
        "lowercaseSelection",
        "settings.shortcutLowercaseSelection",
        ShortcutScope::Editor,
        "Shift+Alt+L",
        "Shift+Alt+L",
        "Shift+Alt+L",
        false,
    ),
    def(
        "convertNamingStyle",
        "settings.shortcutConvertNamingStyle",
        ShortcutScope::Editor,
        "Shift+Alt+C",
        "Shift+Alt+C",
        "Shift+Alt+C",
        false,
    ),
    def("exPasteSqlInCondition", "settings.shortcutExPasteSqlInCondition", ShortcutScope::Editor, "", "", "", false),
    def("toggleFold", "settings.shortcutToggleFold", ShortcutScope::Editor, "Mod+.", "Mod+.", "Mod+.", false),
    def(
        "editTableStructure",
        "settings.shortcutEditTableStructure",
        ShortcutScope::Grid,
        "Mod+Shift+D",
        "Mod+Shift+D",
        "Mod+Shift+D",
        false,
    ),
    def("copyCurrentRow", "settings.shortcutCopyCurrentRow", ShortcutScope::Grid, "Mod+D", "Mod+D", "Mod+D", false),
    def(
        "deleteCurrentRow",
        "settings.shortcutDeleteCurrentRow",
        ShortcutScope::Grid,
        "Delete",
        "Delete",
        "Delete",
        false,
    ),
    def("goToColumn", "settings.shortcutGoToColumn", ShortcutScope::Grid, "", "", "", false),
    def("goToFirstPage", "settings.shortcutGoToFirstPage", ShortcutScope::Grid, "", "", "", false),
    def("goToPreviousPage", "settings.shortcutGoToPreviousPage", ShortcutScope::Grid, "", "", "", false),
    def("goToNextPage", "settings.shortcutGoToNextPage", ShortcutScope::Grid, "", "", "", false),
    def("goToLastPage", "settings.shortcutGoToLastPage", ShortcutScope::Grid, "", "", "", false),
    def("newQuery", "settings.shortcutNewQuery", ShortcutScope::Global, "Mod+T", "Mod+T", "Mod+T", false),
    def("openSettings", "settings.shortcutOpenSettings", ShortcutScope::Global, "Mod+,", "Mod+,", "Mod+,", false),
    def("closeTab", "settings.shortcutCloseTab", ShortcutScope::Global, "Mod+W", "Mod+W", "Mod+W", false),
    def(
        "closeOtherTabs",
        "contextMenu.closeOtherTabs",
        ShortcutScope::Global,
        "Alt+Mod+W",
        "Alt+Mod+W",
        "Shift+Alt+W",
        false,
    ),
    def("focusSearch", "settings.shortcutFocusSearch", ShortcutScope::Global, "Mod+F", "Mod+F", "Mod+F", false),
    def("quickOpen", "settings.shortcutQuickOpen", ShortcutScope::Global, "Mod+P", "Mod+P", "Mod+P", false),
    def(
        "toggleAiPanel",
        "settings.shortcutToggleAiPanel",
        ShortcutScope::Global,
        "Ctrl+Mod+I",
        "Ctrl+Mod+I",
        "Ctrl+Alt+I",
        false,
    ),
    def(
        "navigateTabHistoryBack",
        "settings.shortcutNavigateTabHistoryBack",
        ShortcutScope::Global,
        "Ctrl+Alt+ArrowLeft",
        "Ctrl+Alt+ArrowLeft",
        "Mod+Alt+ArrowLeft",
        false,
    ),
    def(
        "navigateTabHistoryForward",
        "settings.shortcutNavigateTabHistoryForward",
        ShortcutScope::Global,
        "Ctrl+Alt+ArrowRight",
        "Ctrl+Alt+ArrowRight",
        "Mod+Alt+ArrowRight",
        false,
    ),
    def(
        "tabSwitcher",
        "settings.shortcutTabSwitcher",
        ShortcutScope::Global,
        "Ctrl+Tab",
        "Ctrl+Tab",
        "Ctrl+Tab",
        false,
    ),
    def(
        "switchToPreviousTab",
        "settings.shortcutSwitchToPreviousTab",
        ShortcutScope::Global,
        "Shift+Mod+[",
        "Shift+Mod+[",
        "Shift+Mod+[",
        false,
    ),
    def(
        "switchToNextTab",
        "settings.shortcutSwitchToNextTab",
        ShortcutScope::Global,
        "Shift+Mod+]",
        "Shift+Mod+]",
        "Shift+Mod+]",
        false,
    ),
    def("switchToTab1", "settings.shortcutSwitchToTab1", ShortcutScope::Global, "Mod+1", "Mod+1", "Mod+1", false),
    def("switchToTab2", "settings.shortcutSwitchToTab2", ShortcutScope::Global, "Mod+2", "Mod+2", "Mod+2", false),
    def("switchToTab3", "settings.shortcutSwitchToTab3", ShortcutScope::Global, "Mod+3", "Mod+3", "Mod+3", false),
    def("switchToTab4", "settings.shortcutSwitchToTab4", ShortcutScope::Global, "Mod+4", "Mod+4", "Mod+4", false),
    def("switchToTab5", "settings.shortcutSwitchToTab5", ShortcutScope::Global, "Mod+5", "Mod+5", "Mod+5", false),
    def("switchToTab6", "settings.shortcutSwitchToTab6", ShortcutScope::Global, "Mod+6", "Mod+6", "Mod+6", false),
    def("switchToTab7", "settings.shortcutSwitchToTab7", ShortcutScope::Global, "Mod+7", "Mod+7", "Mod+7", false),
    def("switchToTab8", "settings.shortcutSwitchToTab8", ShortcutScope::Global, "Mod+8", "Mod+8", "Mod+8", false),
    def("switchToTab9", "settings.shortcutSwitchToTab9", ShortcutScope::Global, "Mod+9", "Mod+9", "Mod+9", false),
    def("zoomInUi", "settings.shortcutZoomInUi", ShortcutScope::Global, "Mod+=", "Mod+=", "Mod+=", false),
    def("zoomOutUi", "settings.shortcutZoomOutUi", ShortcutScope::Global, "Mod+-", "Mod+-", "Mod+-", false),
    def("resetUiZoom", "settings.shortcutResetUiZoom", ShortcutScope::Global, "Mod+0", "Mod+0", "Mod+0", false),
    def("find", "settings.shortcutFind", ShortcutScope::Editor, "Mod+F", "Mod+F", "Mod+F", false),
    def("replace", "settings.shortcutReplace", ShortcutScope::Editor, "Mod+R", "Mod+R", "Mod+R", false),
    def("refreshData", "settings.shortcutRefreshData", ShortcutScope::Global, "F5", "F5", "F5", false),
    def("toggleResultsPane", "settings.shortcutToggleResultsPane", ShortcutScope::Global, "", "", "", false),
    def("toggleTranspose", "settings.shortcutToggleTranspose", ShortcutScope::Grid, "Tab", "Tab", "Tab", false),
    def("cancelSearch", "settings.shortcutCancelSearch", ShortcutScope::Search, "Escape", "Escape", "Escape", false),
    def("toggleSidebar", "settings.shortcutToggleSidebar", ShortcutScope::Global, "Mod+B", "Mod+B", "Mod+B", false),
    def(
        "toggleZenMode",
        "settings.shortcutToggleZenMode",
        ShortcutScope::Global,
        "Shift+Mod+F12",
        "Shift+Mod+F12",
        "Shift+Mod+F12",
        false,
    ),
    def(
        "copySidebarSelection",
        "settings.shortcutCopySidebarSelection",
        ShortcutScope::Sidebar,
        "Mod+C",
        "Mod+C",
        "Mod+C",
        false,
    ),
    def(
        "pasteSidebarSelection",
        "settings.shortcutPasteSidebarSelection",
        ShortcutScope::Sidebar,
        "Mod+V",
        "Mod+V",
        "Mod+V",
        false,
    ),
    def(
        "editSidebarConnection",
        "settings.shortcutEditSidebarConnection",
        ShortcutScope::Sidebar,
        "Mod+E",
        "Mod+E",
        "Mod+E",
        false,
    ),
    def("openDataInNewTab", "settings.shortcutOpenDataInNewTab", ShortcutScope::Sidebar, "Alt", "Alt", "Alt", true),
    def(
        "viewTableDdl",
        "settings.shortcutViewTableDdl",
        ShortcutScope::Sidebar,
        "Shift+Mod+D",
        "Shift+Mod+D",
        "Shift+Mod+D",
        false,
    ),
    def(
        "sendSelectionToAi",
        "settings.shortcutSendSelectionToAi",
        ShortcutScope::Editor,
        "Mod+Shift+A",
        "Mod+Shift+A",
        "Mod+Shift+A",
        false,
    ),
    def(
        "sqlIntentionActions",
        "settings.shortcutSqlIntentionActions",
        ShortcutScope::Editor,
        "Shift+Mod+Enter",
        "Shift+Mod+Enter",
        "Shift+Mod+Enter",
        false,
    ),
];

/// The 78 definitions, in registry order.
pub fn definitions() -> &'static [ShortcutDef] {
    &DEFINITIONS
}

pub fn definition(id: &str) -> Option<&'static ShortcutDef> {
    DEFINITIONS.iter().find(|def| def.id == id)
}

/// `DEFAULT_SHORTCUT_SETTINGS` (`SR:614`): every id with its `defaultShortcut`.
pub fn default_shortcut_settings() -> Map<String, Value> {
    DEFINITIONS.iter().map(|def| (def.id.to_string(), Value::String(def.default_shortcut.to_string()))).collect()
}

/// `normalizeShortcutSettings(DEFAULT_EDITOR_SETTINGS.shortcuts)`: what the Shortcuts tab's
/// Reset Defaults writes (`SD:1780-1781`).
pub fn reset_shortcut_settings(platform: Platform) -> Map<String, Value> {
    crate::settings::editor::normalize_shortcuts(Some(&Value::Object(default_shortcut_settings())), platform)
}

pub use super::actions::action_for;
