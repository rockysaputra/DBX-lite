//! Where a table's data opens: Vue's `lib/tabs/dataTabReuseMode.ts:1-14`,
//! `lib/tabs/dataTabActivation.ts:1-19` and `lib/sidebar/dataTabOpenPolicy.ts:20-92`.
//!
//! Pure rules over a [`DataTabInfo`] snapshot of each open tab, so the workspace and the fixture
//! replay (`tests/edit_parity.rs`) run the same code.

use serde_json::Value;

pub use crate::sidebar::actions::Activation;

/// `DataTabReuseMode` (`dataTabReuseMode.ts:1-5`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DataTabReuseMode {
    AlwaysNew,
    /// `DEFAULT_DATA_TAB_REUSE_MODE`.
    #[default]
    SameTable,
    ActiveTab,
}

impl DataTabReuseMode {
    /// `DATA_TAB_REUSE_MODES`, in Vue's order.
    pub const ALL: [DataTabReuseMode; 3] =
        [DataTabReuseMode::AlwaysNew, DataTabReuseMode::SameTable, DataTabReuseMode::ActiveTab];

    pub fn as_str(self) -> &'static str {
        match self {
            DataTabReuseMode::AlwaysNew => "always-new",
            DataTabReuseMode::SameTable => "same-table",
            DataTabReuseMode::ActiveTab => "active-tab",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == value)
    }

    /// `normalizeDataTabReuseMode(value, legacyReuseDataTab)` (`dataTabReuseMode.ts:9-14`): a known
    /// string wins, else the legacy boolean `reuseDataTab` (`true` → same table, `false` → always
    /// new), else the default.
    pub fn normalize(value: Option<&Value>, legacy: Option<&Value>) -> Self {
        if let Some(mode) = value.and_then(Value::as_str).and_then(Self::parse) {
            return mode;
        }
        match legacy {
            Some(Value::Bool(true)) => DataTabReuseMode::SameTable,
            Some(Value::Bool(false)) => DataTabReuseMode::AlwaysNew,
            _ => DataTabReuseMode::default(),
        }
    }
}

/// `DataTabOpenMode`: `"default"` (reuse per the setting) or `"new-tab"` (View in New Tab, the
/// `openDataInNewTab` modifier click).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OpenMode {
    #[default]
    Reuse,
    NewTab,
}

/// `DataTabTarget` (`dataTabOpenPolicy.ts:12-18`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DataTabTarget {
    pub connection_id: String,
    pub database: String,
    pub schema: Option<String>,
    pub catalog: Option<String>,
    pub table_name: String,
}

/// The identity part of an open tab's `tableMeta`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TabMetaIdentity {
    pub table_name: String,
    pub schema: Option<String>,
    pub catalog: Option<String>,
}

/// What the policy reads of one open tab (`DataTabLike`, `dataTabOpenPolicy.ts:6-10`, plus the
/// result flags of `canActivateExistingDataTableTab`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DataTabInfo {
    pub id: String,
    /// `tab.mode === "data"`.
    pub is_data: bool,
    pub connection_id: String,
    pub database: String,
    /// `tab.catalog`.
    pub catalog: Option<String>,
    /// `tab.schema`.
    pub schema: Option<String>,
    pub title: String,
    pub meta: Option<TabMetaIdentity>,
    pub pinned: bool,
    pub is_executing: bool,
    pub is_cancelling: bool,
    pub is_explaining: bool,
    /// `!!tab.txnSessionId`.
    pub has_txn_session: bool,
    pub pending_changes: usize,
    pub has_draft: bool,
    /// `!!tab.result`.
    pub has_result: bool,
    /// `isQueryExecutionErrorResult(tab.result)`.
    pub result_is_error: bool,
    /// `!!tab.results?.length`.
    pub has_results: bool,
}

/// Which rule found the tab (`ExistingDataTabCandidate.match`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExistingMatch {
    SameTable,
    ActiveTab,
}

/// `DataTableDoubleClickAction` (`dataTabActivation.ts:5`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoubleClickAction {
    Activate,
    Open,
    None,
}

impl DoubleClickAction {
    pub fn as_str(self) -> &'static str {
        match self {
            DoubleClickAction::Activate => "activate",
            DoubleClickAction::Open => "open",
            DoubleClickAction::None => "none",
        }
    }
}

/// JS `a || b` over optional strings: an empty string is falsy.
fn or_str<'a>(a: Option<&'a str>, b: Option<&'a str>) -> Option<&'a str> {
    a.filter(|value| !value.is_empty()).or(b.filter(|value| !value.is_empty()))
}

fn is_same_database(tab: &DataTabInfo, connection_id: &str, database: &str) -> bool {
    tab.is_data && tab.connection_id == connection_id && tab.database == database
}

/// `dataTabCatalog`: `tab.tableMeta?.catalog || tab.catalog || ""`.
fn tab_catalog(tab: &DataTabInfo) -> &str {
    or_str(tab.meta.as_ref().and_then(|meta| meta.catalog.as_deref()), tab.catalog.as_deref()).unwrap_or("")
}

/// `isSameTable` (`dataTabOpenPolicy.ts:40-43`).
fn is_same_table(tab: &DataTabInfo, target: &DataTabTarget) -> bool {
    let target_schema = target.schema.as_deref().filter(|schema| !schema.is_empty());
    let meta_schema = target_schema.and(tab.meta.as_ref().and_then(|meta| meta.schema.as_deref()));
    let tab_schema = or_str(tab.schema.as_deref(), meta_schema).unwrap_or("");
    let table = or_str(tab.meta.as_ref().map(|meta| meta.table_name.as_str()), Some(tab.title.as_str())).unwrap_or("");
    is_same_database(tab, &target.connection_id, &target.database)
        && tab_catalog(tab) == target.catalog.as_deref().unwrap_or("")
        && tab_schema == target_schema.unwrap_or("")
        && table == target.table_name
}

/// `canReuseActiveDataTab` (`dataTabOpenPolicy.ts:45-51`).
pub fn can_reuse_active_data_tab(tab: Option<&DataTabInfo>, target: &DataTabTarget) -> bool {
    tab.is_some_and(|tab| {
        is_same_database(tab, &target.connection_id, &target.database)
            && tab_catalog(tab) == target.catalog.as_deref().unwrap_or("")
            && !tab.pinned
            && !tab.is_executing
            && !tab.is_cancelling
            && !tab.is_explaining
            && !tab.has_txn_session
            && tab.pending_changes == 0
            && !tab.has_draft
    })
}

/// `canApplyDataTabMetadata` (`dataTabOpenPolicy.ts:57-59`): a metadata answer lands only on a
/// tab that still shows the table it was loaded for.
pub fn can_apply_data_tab_metadata(tab: Option<&DataTabInfo>, target: &DataTabTarget) -> bool {
    tab.is_some_and(|tab| is_same_table(tab, target))
}

/// `dataTabMetadataNeedsRefresh` (`dataTabOpenPolicy.ts:61-64`), in milliseconds.
pub fn data_tab_metadata_needs_refresh(
    has_columns: bool,
    updated_at_ms: Option<u64>,
    max_age_ms: u64,
    now_ms: u64,
) -> bool {
    match updated_at_ms {
        Some(updated) if has_columns => now_ms.saturating_sub(updated) >= max_age_ms,
        _ => true,
    }
}

/// `findExistingDataTabCandidate` (`dataTabOpenPolicy.ts:79-92`): the index of the tab to reuse
/// and why. A new-tab open and `always-new` never reuse; a tab of the same table wins; with
/// `active-tab` the active data tab of the same database is reused when it is idle.
pub fn find_existing_data_tab(
    tabs: &[DataTabInfo],
    target: &DataTabTarget,
    mode: OpenMode,
    reuse: DataTabReuseMode,
    active: Option<&str>,
) -> Option<(usize, ExistingMatch)> {
    if mode == OpenMode::NewTab || reuse == DataTabReuseMode::AlwaysNew {
        return None;
    }
    if let Some(index) = tabs.iter().position(|tab| is_same_table(tab, target)) {
        return Some((index, ExistingMatch::SameTable));
    }
    if reuse == DataTabReuseMode::ActiveTab {
        let index = tabs.iter().position(|tab| Some(tab.id.as_str()) == active)?;
        if can_reuse_active_data_tab(tabs.get(index), target) {
            return Some((index, ExistingMatch::ActiveTab));
        }
    }
    None
}

/// `canActivateExistingDataTableTab(tab, { activateExecuting })` (`dataTabActivation.ts:7-11`).
pub fn can_activate_existing_data_tab(tab: &DataTabInfo, activate_executing: bool) -> bool {
    if tab.is_executing {
        return activate_executing;
    }
    if tab.has_result && tab.result_is_error {
        return false;
    }
    tab.has_result || tab.has_results
}

/// `dataTableDoubleClickAction(tab, activation, reuseMode)` (`dataTabActivation.ts:13-19`).
pub fn double_click_action(
    tab: Option<&DataTabInfo>,
    activation: Activation,
    reuse: DataTabReuseMode,
) -> DoubleClickAction {
    if activation == Activation::Single {
        return DoubleClickAction::None;
    }
    if reuse == DataTabReuseMode::AlwaysNew {
        return DoubleClickAction::Open;
    }
    match tab {
        None => DoubleClickAction::Open,
        Some(tab) if !can_activate_existing_data_tab(tab, true) => DoubleClickAction::Open,
        Some(_) => DoubleClickAction::Activate,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tab(id: &str, table: &str) -> DataTabInfo {
        DataTabInfo {
            id: id.into(),
            is_data: true,
            connection_id: "c1".into(),
            database: "app".into(),
            title: table.into(),
            meta: Some(TabMetaIdentity { table_name: table.into(), schema: Some("public".into()), catalog: None }),
            has_result: true,
            ..DataTabInfo::default()
        }
    }

    fn target(table: &str) -> DataTabTarget {
        DataTabTarget {
            connection_id: "c1".into(),
            database: "app".into(),
            schema: Some("public".into()),
            catalog: None,
            table_name: table.into(),
        }
    }

    #[test]
    fn reuse_mode_normalises_like_vue() {
        assert_eq!(DataTabReuseMode::normalize(Some(&json!("active-tab")), None), DataTabReuseMode::ActiveTab);
        assert_eq!(
            DataTabReuseMode::normalize(Some(&json!("SAME-TABLE")), Some(&json!(false))),
            DataTabReuseMode::AlwaysNew
        );
        assert_eq!(DataTabReuseMode::normalize(None, Some(&json!(true))), DataTabReuseMode::SameTable);
        assert_eq!(DataTabReuseMode::normalize(Some(&json!(3)), Some(&json!("yes"))), DataTabReuseMode::SameTable);
    }

    #[test]
    fn same_table_wins_then_active_tab() {
        let tabs = vec![tab("a", "orders"), tab("b", "users")];
        let hit = find_existing_data_tab(&tabs, &target("users"), OpenMode::Reuse, DataTabReuseMode::SameTable, None);
        assert_eq!(hit, Some((1, ExistingMatch::SameTable)));
        assert_eq!(
            find_existing_data_tab(&tabs, &target("users"), OpenMode::NewTab, DataTabReuseMode::SameTable, None),
            None
        );
        let hit = find_existing_data_tab(&tabs, &target("x"), OpenMode::Reuse, DataTabReuseMode::ActiveTab, Some("a"));
        assert_eq!(hit, Some((0, ExistingMatch::ActiveTab)));
        let mut busy = tabs.clone();
        busy[0].pending_changes = 1;
        assert_eq!(
            find_existing_data_tab(&busy, &target("x"), OpenMode::Reuse, DataTabReuseMode::ActiveTab, Some("a")),
            None
        );
    }

    #[test]
    fn double_click_follows_activation() {
        let open = tab("a", "users");
        assert_eq!(
            double_click_action(Some(&open), Activation::Single, DataTabReuseMode::SameTable),
            DoubleClickAction::None
        );
        assert_eq!(
            double_click_action(Some(&open), Activation::Double, DataTabReuseMode::SameTable),
            DoubleClickAction::Activate
        );
        assert_eq!(
            double_click_action(Some(&open), Activation::Double, DataTabReuseMode::AlwaysNew),
            DoubleClickAction::Open
        );
        assert_eq!(double_click_action(None, Activation::Double, DataTabReuseMode::SameTable), DoubleClickAction::Open);
    }
}
