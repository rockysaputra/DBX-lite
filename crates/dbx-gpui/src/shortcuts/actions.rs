//! The GPUI action of every registry id ([`action_for`]).
//!
//! Ids whose feature exists dispatch to the existing action (the workspace's tab actions, the
//! editor's run actions, gpui-base's editing actions). The others get an action of their own
//! here. Their handler is what GPUI does today for that id (nothing, where the feature is a later
//! task or phase); `docs/gpui/parity-gaps.md` lists those.

use gpui_kit::component::input::{Indent, OutdentInline, Redo, Replace, Search, SelectAll, ShowCompletions, Undo};
use gpui_kit::{actions, Action};

use crate::editor::{RunQuery, RunQueryInNewResult};
use crate::workspace::shortcuts as ws;

actions!(
    dbx_shortcut,
    [
        // global
        FocusSearch,
        QuickOpen,
        ToggleAiPanel,
        ToggleResultsPane,
        ToggleZenMode,
        ZoomInUi,
        ZoomOutUi,
        ResetUiZoom,
        // editor
        ExplainSql,
        FormatSql,
        ExpandSelectStar,
        ToggleLineComment,
        ToggleBlockComment,
        AcceptCompletion,
        InsertLineBelow,
        JoinLines,
        DuplicateLine,
        DeleteLine,
        MoveLineUp,
        MoveLineDown,
        CopyLineUp,
        CopyLineDown,
        ExtendSelection,
        AddNextSelectionOccurrence,
        SelectAllSelectionOccurrences,
        UppercaseSelection,
        LowercaseSelection,
        ConvertNamingStyle,
        ExPasteSqlInCondition,
        ToggleFold,
        SendSelectionToAi,
        SqlIntentionActions,
        // grid
        EditTableStructure,
        CopyCurrentRow,
        DeleteCurrentRow,
        GoToColumn,
        GoToFirstPage,
        GoToPreviousPage,
        GoToNextPage,
        GoToLastPage,
        ToggleTranspose,
        // search
        CancelSearch,
        // sidebar
        CopySidebarSelection,
        PasteSidebarSelection,
        EditSidebarConnection,
        OpenDataInNewTab,
        ViewTableDdl
    ]
);

/// A user SQL shortcut (`sqlShortcuts[].id`), bound in the editor scope
/// (`runSqlShortcutAction`, `QueryEditor.vue:2206-2216`).
#[derive(Clone, PartialEq, Debug, gpui_kit::Action)]
#[action(namespace = dbx_shortcut, no_json)]
pub struct RunSqlShortcut(pub String);

/// The action a registry id dispatches; `None` for an unknown id.
pub fn action_for(id: &str) -> Option<Box<dyn Action>> {
    let action: Box<dyn Action> = match id {
        "executeSql" => Box::new(RunQuery),
        "executeSqlInNewResultTab" => Box::new(RunQueryInNewResult),
        "explainSql" => Box::new(ExplainSql),
        "formatSql" => Box::new(FormatSql),
        "expandSelectStar" => Box::new(ExpandSelectStar),
        "toggleLineComment" => Box::new(ToggleLineComment),
        "toggleBlockComment" => Box::new(ToggleBlockComment),
        "saveSql" => Box::new(ws::SaveSql),
        "acceptCompletion" => Box::new(AcceptCompletion),
        "triggerCompletion" => Box::new(ShowCompletions),
        "indentMore" => Box::new(Indent),
        "indentLess" => Box::new(OutdentInline),
        "insertLineBelow" => Box::new(InsertLineBelow),
        "joinLines" => Box::new(JoinLines),
        "duplicateLine" => Box::new(DuplicateLine),
        "deleteLine" => Box::new(DeleteLine),
        "moveLineUp" => Box::new(MoveLineUp),
        "moveLineDown" => Box::new(MoveLineDown),
        "copyLineUp" => Box::new(CopyLineUp),
        "copyLineDown" => Box::new(CopyLineDown),
        "undo" => Box::new(Undo),
        "redo" => Box::new(Redo),
        "selectAll" => Box::new(SelectAll),
        "extendSelection" => Box::new(ExtendSelection),
        "addNextSelectionOccurrence" => Box::new(AddNextSelectionOccurrence),
        "selectAllSelectionOccurrences" => Box::new(SelectAllSelectionOccurrences),
        "uppercaseSelection" => Box::new(UppercaseSelection),
        "lowercaseSelection" => Box::new(LowercaseSelection),
        "convertNamingStyle" => Box::new(ConvertNamingStyle),
        "exPasteSqlInCondition" => Box::new(ExPasteSqlInCondition),
        "toggleFold" => Box::new(ToggleFold),
        "editTableStructure" => Box::new(EditTableStructure),
        "copyCurrentRow" => Box::new(CopyCurrentRow),
        "deleteCurrentRow" => Box::new(DeleteCurrentRow),
        "goToColumn" => Box::new(GoToColumn),
        "goToFirstPage" => Box::new(GoToFirstPage),
        "goToPreviousPage" => Box::new(GoToPreviousPage),
        "goToNextPage" => Box::new(GoToNextPage),
        "goToLastPage" => Box::new(GoToLastPage),
        "newQuery" => Box::new(ws::NewQuery),
        "openSettings" => Box::new(ws::OpenSettings),
        "closeTab" => Box::new(ws::CloseTab),
        "closeOtherTabs" => Box::new(ws::CloseOtherTabs),
        "focusSearch" => Box::new(FocusSearch),
        "quickOpen" => Box::new(QuickOpen),
        "toggleAiPanel" => Box::new(ToggleAiPanel),
        "navigateTabHistoryBack" => Box::new(ws::TabHistoryBack),
        "navigateTabHistoryForward" => Box::new(ws::TabHistoryForward),
        "tabSwitcher" => Box::new(ws::TabSwitcher),
        "switchToPreviousTab" => Box::new(ws::PreviousTab),
        "switchToNextTab" => Box::new(ws::NextTab),
        "zoomInUi" => Box::new(ZoomInUi),
        "zoomOutUi" => Box::new(ZoomOutUi),
        "resetUiZoom" => Box::new(ResetUiZoom),
        "find" => Box::new(Search),
        "replace" => Box::new(Replace),
        "refreshData" => Box::new(ws::RefreshData),
        "toggleResultsPane" => Box::new(ToggleResultsPane),
        "toggleTranspose" => Box::new(ToggleTranspose),
        "cancelSearch" => Box::new(CancelSearch),
        "toggleSidebar" => Box::new(ws::ToggleSidebar),
        "toggleZenMode" => Box::new(ToggleZenMode),
        "copySidebarSelection" => Box::new(CopySidebarSelection),
        "pasteSidebarSelection" => Box::new(PasteSidebarSelection),
        "editSidebarConnection" => Box::new(EditSidebarConnection),
        "openDataInNewTab" => Box::new(OpenDataInNewTab),
        "viewTableDdl" => Box::new(ViewTableDdl),
        "sendSelectionToAi" => Box::new(SendSelectionToAi),
        "sqlIntentionActions" => Box::new(SqlIntentionActions),
        _ => {
            let n = id.strip_prefix("switchToTab")?.parse::<usize>().ok().filter(|n| (1..=9).contains(n))?;
            Box::new(ws::SwitchToTab(n))
        }
    };
    Some(action)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_registry_id_has_an_action() {
        for def in super::super::registry::definitions() {
            assert!(action_for(def.id).is_some(), "{}", def.id);
        }
        assert!(action_for("switchToTab0").is_none());
        assert!(action_for("nope").is_none());
    }
}
