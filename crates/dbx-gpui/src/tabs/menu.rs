//! The tab context menu as data (`getTabMenuItems`, `EditorGroupTabBar.vue:1063-1178`) through the
//! builders of `lib/tabs/tabMenu.ts`.
//!
//! The order is Vue's: Shorten / Show Full Tab Titles, Rename (query tabs) and Duplicate (query
//! tabs), Copy Name, Open in new window, Locate in sidebar, a separator, Pin / Unpin, Split Right,
//! Split Down, Change Split Direction (two or more groups), Unsplit (a group but the first), Close
//! Other Tabs, Close Tabs to the Left, Close Tabs to the Right, Close All Tabs, Close Tab Group (a
//! group mode is on), Close Tab.
//!
//! Entries whose target a later plan builds keep Vue's label, icon, place and condition and are
//! drawn disabled ([`TabMenuEntry::is_enabled`], ruling R6): Open in new window (detached windows,
//! P7). The split actions are built (P2.7 Task 5, [`SPLIT_BUILT`]). `enabled` is Vue's own state,
//! which the menu-shape tests compare.
//!
//! Vue's Close All Tabs is not `variant: "destructive"` in this menu (`createCloseAllTabMenuItem`
//! is called without one), so it is not destructive here either; the brief says it is, Vue wins.
//! Vue passes no shortcut to Close Other Tabs, so none is shown.

use super::model::{TabId, TabMode, TabRecord, TabStore};
use crate::icons::IconName;
use crate::sidebar::search::LocateTarget;

/// `splitTabRight` / `splitTabDown` / `setOrientation` / `unsplitTab` exist (P2.7 Task 5, `tabs::groups`).
pub const SPLIT_BUILT: bool = true;
/// Detached windows are P7 (ruling R6, R10).
pub const DETACH_BUILT: bool = false;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabMenuAction {
    ToggleCompactTitles,
    Rename,
    Duplicate,
    CopyName,
    OpenInNewWindow,
    Locate,
    TogglePin,
    SplitRight,
    SplitDown,
    ChangeSplitDirection,
    Unsplit,
    CloseOthers,
    CloseLeft,
    CloseRight,
    CloseAll,
    CloseGroup,
    Close,
}

impl TabMenuAction {
    /// The name the fixture records for the builder callbacks (`rename`, `closeOthers`, ...).
    pub fn vue_name(self) -> &'static str {
        match self {
            TabMenuAction::ToggleCompactTitles => "toggleCompactTitles",
            TabMenuAction::Rename => "rename",
            TabMenuAction::Duplicate => "duplicate",
            TabMenuAction::CopyName => "copyName",
            TabMenuAction::OpenInNewWindow => "openInNewWindow",
            TabMenuAction::Locate => "locate",
            TabMenuAction::TogglePin => "togglePin",
            TabMenuAction::SplitRight => "splitRight",
            TabMenuAction::SplitDown => "splitDown",
            TabMenuAction::ChangeSplitDirection => "changeSplitDirection",
            TabMenuAction::Unsplit => "unsplit",
            TabMenuAction::CloseOthers => "closeOthers",
            TabMenuAction::CloseLeft => "closeLeft",
            TabMenuAction::CloseRight => "closeRight",
            TabMenuAction::CloseAll => "closeAll",
            TabMenuAction::CloseGroup => "closeGroup",
            TabMenuAction::Close => "close",
        }
    }

    /// Whether the target of the action exists in this build.
    fn built(self) -> bool {
        match self {
            TabMenuAction::OpenInNewWindow => DETACH_BUILT,
            TabMenuAction::SplitRight
            | TabMenuAction::SplitDown
            | TabMenuAction::ChangeSplitDirection
            | TabMenuAction::Unsplit => SPLIT_BUILT,
            _ => true,
        }
    }
}

/// One row of the tab menu. `label_key` is the Vue i18n key; the separator has none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabMenuEntry {
    pub label_key: &'static str,
    pub icon: Option<IconName>,
    pub action: Option<TabMenuAction>,
    /// Vue's own `!disabled`.
    pub enabled: bool,
    pub destructive: bool,
    pub separator: bool,
}

impl TabMenuEntry {
    fn new(label_key: &'static str, icon: IconName, action: TabMenuAction) -> Self {
        TabMenuEntry {
            label_key,
            icon: Some(icon),
            action: Some(action),
            enabled: true,
            destructive: false,
            separator: false,
        }
    }

    fn disabled_if(mut self, disabled: bool) -> Self {
        self.enabled = !disabled;
        self
    }

    fn separator() -> Self {
        TabMenuEntry { label_key: "", icon: None, action: None, enabled: true, destructive: false, separator: true }
    }

    /// What the menu draws and accepts: Vue enables it and its target exists.
    pub fn is_enabled(&self) -> bool {
        self.enabled && self.action.is_none_or(TabMenuAction::built)
    }
}

/// What `getTabMenuItems` reads.
pub struct TabMenuCtx<'a> {
    pub store: &'a TabStore,
    pub tab: &'a TabRecord,
    /// The pane's display order (`sortedPinnedTabs` / `sortedRegularTabs` joined), which Close Left
    /// and Right walk.
    pub display_order: &'a [TabId],
    /// `compactTabTitle`.
    pub compact: bool,
    /// `!!activeTabSidebarTarget(tab)`.
    pub can_locate: bool,
    /// `tabGroupMode !== "none"`.
    pub group_mode_on: bool,
    /// The index of the pane's group in `queryStore.groups`; `isSecondaryGroup` is `!= 0`.
    pub group_index: usize,
}

/// `canRenameTab`.
pub fn can_rename(tab: &TabRecord) -> bool {
    tab.mode == TabMode::Query
}

/// `isDetachableTab`.
pub fn is_detachable(tab: &TabRecord) -> bool {
    matches!(tab.mode, TabMode::Query | TabMode::Data)
}

/// The group cap (`groupCapacityReached`: `queryStore.groups.length >= 4`).
pub use super::groups::MAX_GROUPS;

/// `getTabMenuItems(tab)`.
pub fn tab_menu(c: &TabMenuCtx) -> Vec<TabMenuEntry> {
    use super::model::CloseKind;
    let mut items = Vec::new();
    items.push(if c.compact {
        TabMenuEntry::new("contextMenu.fullTabTitle", IconName::Maximize2, TabMenuAction::ToggleCompactTitles)
    } else {
        TabMenuEntry::new("contextMenu.compactTabTitle", IconName::Minimize2, TabMenuAction::ToggleCompactTitles)
    });
    // `createRenameDuplicateTabItems`: Duplicate has `visible: canRename`.
    if can_rename(c.tab) {
        items.push(TabMenuEntry::new("contextMenu.renameTab", IconName::Pencil, TabMenuAction::Rename));
        items.push(TabMenuEntry::new("contextMenu.duplicateTab", IconName::Copy, TabMenuAction::Duplicate));
    }
    items.push(TabMenuEntry::new("contextMenu.copyName", IconName::Copy, TabMenuAction::CopyName));
    // `visible: canDetachTabs && isDetachableTab(tab)`; `canDetachTabs` is `isDesktop`.
    if is_detachable(c.tab) {
        items.push(TabMenuEntry::new("tabs.openInNewWindow", IconName::Maximize2, TabMenuAction::OpenInNewWindow));
    }
    // `createLocateTabMenuItem`.
    if c.can_locate {
        items.push(TabMenuEntry::new("sidebar.locateActiveTab", IconName::Crosshair, TabMenuAction::Locate));
    }
    items.push(TabMenuEntry::separator());
    items.push(TabMenuEntry::new(
        if c.tab.pinned { "contextMenu.unpinTab" } else { "contextMenu.pinTab" },
        IconName::Pin,
        TabMenuAction::TogglePin,
    ));
    // `splitUnavailable`: at the four-group cap or with a single open tab.
    let group_count = c.store.groups().len();
    let split_unavailable = group_count >= MAX_GROUPS || c.store.tabs().len() <= 1;
    items.push(
        TabMenuEntry::new("contextMenu.splitRight", IconName::ArrowRight, TabMenuAction::SplitRight)
            .disabled_if(split_unavailable),
    );
    items.push(
        TabMenuEntry::new("contextMenu.splitDown", IconName::ArrowDown, TabMenuAction::SplitDown)
            .disabled_if(split_unavailable),
    );
    // `canChangeOrientation`.
    if group_count >= 2 {
        items.push(TabMenuEntry::new(
            "contextMenu.changeOrientation",
            IconName::RotateCw,
            TabMenuAction::ChangeSplitDirection,
        ));
    }
    // `isSecondaryGroup`.
    if c.group_index != 0 {
        items.push(TabMenuEntry::new("contextMenu.unsplit", IconName::ArrowRight, TabMenuAction::Unsplit));
    }
    items.push(TabMenuEntry::new("contextMenu.closeOtherTabs", IconName::X, TabMenuAction::CloseOthers));
    let left = c.store.close_set(&c.tab.id, CloseKind::Left, c.display_order);
    let right = c.store.close_set(&c.tab.id, CloseKind::Right, c.display_order);
    items.push(
        TabMenuEntry::new("contextMenu.closeLeftTabs", IconName::X, TabMenuAction::CloseLeft)
            .disabled_if(left.is_empty()),
    );
    items.push(
        TabMenuEntry::new("contextMenu.closeRightTabs", IconName::X, TabMenuAction::CloseRight)
            .disabled_if(right.is_empty()),
    );
    items.push(TabMenuEntry::new("contextMenu.closeAllTabs", IconName::X, TabMenuAction::CloseAll));
    if c.group_mode_on {
        items.push(TabMenuEntry::new("contextMenu.closeTabGroup", IconName::X, TabMenuAction::CloseGroup));
    }
    items.push(TabMenuEntry::new("contextMenu.closeTab", IconName::X, TabMenuAction::Close));
    items
}

/// What "Locate in sidebar" scrolls to (`ActiveTabSidebarTarget`, `lib/sidebar/sidebarActiveTabTarget.ts`).
/// The sidebar's `LocateTarget` covers the connection, database, schema and table targets; a saved
/// SQL file is a row of the SQL Library (Task 9).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SidebarTarget {
    Locate(LocateTarget),
    SavedSqlFile(String),
}

/// `activeTabSidebarTarget(tab)` for the tab modes GPUI opens (query, data) and the connection
/// level pages. The `catalog` of a query context is not carried by `LocateTarget` (parity-gaps).
pub fn sidebar_target(tab: &TabRecord) -> Option<SidebarTarget> {
    let locate = |database: Option<String>, schema: Option<String>, table: Option<String>| {
        Some(SidebarTarget::Locate(LocateTarget {
            connection_id: tab.connection_id.clone(),
            database,
            schema,
            table,
            saved_sql_id: None,
        }))
    };
    match &tab.mode {
        TabMode::Other(mode) if mode == "databases" => return locate(None, None, None),
        TabMode::Data => {
            let name = tab.table_name.clone().filter(|name| !name.is_empty()).unwrap_or_else(|| tab.title.clone());
            if name.is_empty() {
                return None;
            }
            let schema = tab.table_meta_schema().map(str::to_string);
            return locate(Some(tab.database.clone()), schema, Some(name));
        }
        _ => {}
    }
    if let Some(id) = tab.saved_sql_id.as_ref().filter(|id| !id.is_empty()) {
        return Some(SidebarTarget::SavedSqlFile(id.clone()));
    }
    if tab.mode == TabMode::Query {
        if tab.connection_id.is_empty() || tab.database.is_empty() {
            return None;
        }
        return locate(Some(tab.database.clone()), tab.schema.clone().filter(|schema| !schema.is_empty()), None);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::super::model::{RegisterOptions, TabMode};
    use super::*;

    fn tab(id: &str, mode: TabMode, pinned: bool) -> TabRecord {
        let mut tab = TabRecord::blank(id.into(), 1, "c1", "app", mode);
        tab.title = id.into();
        tab.pinned = pinned;
        tab
    }

    fn store_with(tabs: Vec<TabRecord>) -> TabStore {
        let mut store = TabStore::new();
        for tab in tabs {
            store.register(tab, RegisterOptions::default());
        }
        store
    }

    fn order(store: &TabStore) -> Vec<TabId> {
        store.groups()[0].tab_ids.clone()
    }

    /// `(key, enabled, destructive)` with the separator as `("-", true, false)`.
    fn shape(store: &TabStore, id: &str, compact: bool, locate: bool, group_mode: bool) -> Vec<(String, bool, bool)> {
        let order = order(store);
        let ctx = TabMenuCtx {
            store,
            tab: store.tab(id).unwrap(),
            display_order: &order,
            compact,
            can_locate: locate,
            group_mode_on: group_mode,
            group_index: 0,
        };
        tab_menu(&ctx)
            .into_iter()
            .map(|entry| {
                (
                    if entry.separator { "-".to_string() } else { entry.label_key.to_string() },
                    entry.enabled,
                    entry.destructive,
                )
            })
            .collect()
    }

    fn row(key: &str, enabled: bool) -> (String, bool, bool) {
        (key.to_string(), enabled, false)
    }

    /// `getTabMenuItems` for a query tab among three (the middle one): TB:1063-1178.
    #[test]
    fn tab_menu_matches_vue_query_tab() {
        let store = store_with(vec![
            tab("a", TabMode::Query, false),
            tab("b", TabMode::Query, false),
            tab("c", TabMode::Query, false),
        ]);
        assert_eq!(
            shape(&store, "b", false, true, false),
            vec![
                row("contextMenu.compactTabTitle", true),
                row("contextMenu.renameTab", true),
                row("contextMenu.duplicateTab", true),
                row("contextMenu.copyName", true),
                row("tabs.openInNewWindow", true),
                row("sidebar.locateActiveTab", true),
                ("-".into(), true, false),
                row("contextMenu.pinTab", true),
                row("contextMenu.splitRight", true),
                row("contextMenu.splitDown", true),
                row("contextMenu.closeOtherTabs", true),
                row("contextMenu.closeLeftTabs", true),
                row("contextMenu.closeRightTabs", true),
                row("contextMenu.closeAllTabs", true),
                row("contextMenu.closeTab", true),
            ]
        );
    }

    #[test]
    fn tab_menu_matches_vue_pinned_query_tab() {
        let store = store_with(vec![tab("a", TabMode::Query, true), tab("b", TabMode::Query, false)]);
        let rows = shape(&store, "a", true, false, false);
        assert_eq!(rows[0], row("contextMenu.fullTabTitle", true));
        assert!(rows.contains(&row("contextMenu.unpinTab", true)));
        assert!(!rows.iter().any(|(key, _, _)| key == "sidebar.locateActiveTab"));
        // The pinned section holds only `a`: nothing to the left or right.
        assert!(rows.contains(&row("contextMenu.closeLeftTabs", false)));
        assert!(rows.contains(&row("contextMenu.closeRightTabs", false)));
    }

    #[test]
    fn tab_menu_matches_vue_data_tab() {
        let store = store_with(vec![tab("a", TabMode::Query, false), tab("d", TabMode::Data, false)]);
        let rows = shape(&store, "d", false, true, false);
        // canRenameTab is false for a data tab: no Rename and no Duplicate; it still detaches and locates.
        assert!(!rows.iter().any(|(key, _, _)| key == "contextMenu.renameTab" || key == "contextMenu.duplicateTab"));
        assert!(rows.contains(&row("tabs.openInNewWindow", true)));
        assert!(rows.contains(&row("sidebar.locateActiveTab", true)));
    }

    #[test]
    fn tab_menu_matches_vue_the_only_tab() {
        let store = store_with(vec![tab("a", TabMode::Query, false)]);
        let rows = shape(&store, "a", false, false, false);
        // `splitUnavailable`: a single open tab; no tabs to either side.
        assert!(rows.contains(&row("contextMenu.splitRight", false)));
        assert!(rows.contains(&row("contextMenu.splitDown", false)));
        assert!(rows.contains(&row("contextMenu.closeLeftTabs", false)));
        assert!(rows.contains(&row("contextMenu.closeRightTabs", false)));
        assert!(rows.contains(&row("contextMenu.closeOtherTabs", true)), "Vue never disables Close Other Tabs");
    }

    #[test]
    fn tab_menu_matches_vue_leftmost_and_rightmost() {
        let store = store_with(vec![
            tab("a", TabMode::Query, false),
            tab("b", TabMode::Query, false),
            tab("c", TabMode::Query, false),
        ]);
        let left = shape(&store, "a", false, false, false);
        assert!(left.contains(&row("contextMenu.closeLeftTabs", false)));
        assert!(left.contains(&row("contextMenu.closeRightTabs", true)));
        let right = shape(&store, "c", false, false, false);
        assert!(right.contains(&row("contextMenu.closeLeftTabs", true)));
        assert!(right.contains(&row("contextMenu.closeRightTabs", false)));
    }

    #[test]
    fn tab_menu_matches_vue_four_groups_and_group_mode() {
        let mut store = store_with(vec![tab("a", TabMode::Query, false), tab("b", TabMode::Query, false)]);
        // Four groups: both splits disabled; two or more groups offer Change Split Direction.
        for n in 1..4 {
            store.push_empty_group_for_test(format!("g{n}"));
        }
        let rows = shape(&store, "a", false, false, true);
        assert!(rows.contains(&row("contextMenu.splitRight", false)));
        assert!(rows.contains(&row("contextMenu.splitDown", false)));
        assert!(rows.contains(&row("contextMenu.changeOrientation", true)));
        // Group mode on adds Close Tab Group between Close All and Close.
        let keys: Vec<&str> = rows.iter().map(|(key, _, _)| key.as_str()).collect();
        let at = keys.iter().position(|key| *key == "contextMenu.closeTabGroup").unwrap();
        assert_eq!(keys[at - 1], "contextMenu.closeAllTabs");
        assert_eq!(keys[at + 1], "contextMenu.closeTab");
    }

    #[test]
    fn unsplit_only_in_a_secondary_group() {
        let store = store_with(vec![tab("a", TabMode::Query, false), tab("b", TabMode::Query, false)]);
        let order = order(&store);
        let ctx = |group_index| TabMenuCtx {
            store: &store,
            tab: store.tab("a").unwrap(),
            display_order: &order,
            compact: false,
            can_locate: false,
            group_mode_on: false,
            group_index,
        };
        assert!(!tab_menu(&ctx(0)).iter().any(|entry| entry.action == Some(TabMenuAction::Unsplit)));
        assert!(tab_menu(&ctx(1)).iter().any(|entry| entry.action == Some(TabMenuAction::Unsplit)));
    }

    #[test]
    fn later_plan_entries_are_drawn_disabled() {
        let store = store_with(vec![tab("a", TabMode::Query, false), tab("b", TabMode::Query, false)]);
        let order = order(&store);
        let ctx = TabMenuCtx {
            store: &store,
            tab: store.tab("a").unwrap(),
            display_order: &order,
            compact: false,
            can_locate: false,
            group_mode_on: false,
            group_index: 0,
        };
        for entry in tab_menu(&ctx) {
            match entry.action {
                Some(TabMenuAction::OpenInNewWindow) => assert!(!entry.is_enabled(), "{:?}", entry.action),
                // Built in Task 5: two tabs, one group, so both splits are enabled.
                Some(TabMenuAction::SplitRight | TabMenuAction::SplitDown) => {
                    assert!(entry.is_enabled(), "{:?}", entry.action)
                }
                Some(action) => assert_eq!(entry.is_enabled(), entry.enabled, "{action:?}"),
                None => {}
            }
        }
    }

    #[test]
    fn sidebar_target_follows_vue() {
        let query = tab("q", TabMode::Query, false);
        assert_eq!(
            sidebar_target(&query),
            Some(SidebarTarget::Locate(LocateTarget {
                connection_id: "c1".into(),
                database: Some("app".into()),
                schema: None,
                table: None,
                saved_sql_id: None
            }))
        );
        let mut blank = tab("q", TabMode::Query, false);
        blank.database.clear();
        assert_eq!(sidebar_target(&blank), None);
        let mut data = tab("d", TabMode::Data, false);
        data.title = "orders".into();
        data.schema = Some("public".into());
        assert_eq!(
            sidebar_target(&data),
            Some(SidebarTarget::Locate(LocateTarget {
                connection_id: "c1".into(),
                database: Some("app".into()),
                schema: Some("public".into()),
                table: Some("orders".into()),
                saved_sql_id: None
            }))
        );
        let mut saved = tab("s", TabMode::Query, false);
        saved.saved_sql_id = Some("sql-1".into());
        assert_eq!(sidebar_target(&saved), Some(SidebarTarget::SavedSqlFile("sql-1".into())));
    }
}
