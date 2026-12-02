//! The tab store: every open tab, the editor groups that own them and the activation history
//! (P2.7 Task 1, pure).
//!
//! Mirrors the model part of `stores/queryStore.ts` (`QS`): `registerOpenTab` (`QS:1058-1084`),
//! `activateTab` (`QS:1019-1032`), `closeTab` (`QS:3454-3509`), `duplicateTab` (`QS:3730-3818`),
//! `renameTab` (`QS:4284-4304`), `togglePinnedTab` (`QS:4413-4425`), `isTabDirty` (`QS:3192-3201`),
//! `findTabByIdentity` (`QS:2511-2516`), `rememberActiveTab` (`QS:7480-7483`), the close sets of
//! `closeOtherTabsInGroup` / `closeAllTabsInGroup` (`QS:3625-3647`) and of the tab menu
//! (`EditorGroupTabBar.vue:1043-1060`, `:1147-1167`), and `activateAdjacentTab` / `activateTabByIndex`
//! (`App.vue:2984-2995`). Side effects of closing (rollback, cancel, session close) stay with the
//! caller (P2.4 `QuerySurface::close_session`).
//!
//! Tab ids are uuid v4 strings, as in Vue (`uuid()`); a tab keeps its id for its whole life, which
//! is what the result-grid layout scope and the persisted payload (Task 6) key on.

use std::fmt;

use serde_json::{Map, Value};

use crate::query::rules::js_trim;
use crate::table_data::open_policy::{
    find_existing_data_tab, DataTabInfo, DataTabReuseMode, DataTabTarget, ExistingMatch, OpenMode, TabMetaIdentity,
};

/// A tab's stable id (uuid v4, as Vue's `uuid()`).
pub type TabId = String;

/// A fresh tab id.
pub fn new_tab_id() -> TabId {
    uuid::Uuid::new_v4().to_string()
}

/// `QueryTab.mode`. Query, table data and structure are the kinds GPUI opens or edits today; every
/// other Vue mode (`mongo`, `redis`, `objects`, ...) round-trips as [`TabMode::Other`] so a restored
/// Tauri tab keeps its title, icon and label.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TabMode {
    Query,
    Data,
    Structure,
    Other(String),
}

impl TabMode {
    /// The Vue `mode` string.
    pub fn as_str(&self) -> &str {
        match self {
            TabMode::Query => "query",
            TabMode::Data => "data",
            TabMode::Structure => "structure",
            TabMode::Other(mode) => mode,
        }
    }

    pub fn from_vue(mode: &str) -> TabMode {
        match mode {
            "query" => TabMode::Query,
            "data" => TabMode::Data,
            "structure" => TabMode::Structure,
            other => TabMode::Other(other.to_string()),
        }
    }
}

/// An external SQL file's identity (`lib/sqlFile`): size, modified time and a content hash.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileVersion {
    pub size_bytes: u64,
    pub modified_ns: String,
    pub content_hash: String,
}

/// `externalSqlPath` and friends: the file a query tab is linked to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalLink {
    pub path: String,
    pub version: Option<FileVersion>,
    pub ignored_version: Option<FileVersion>,
    /// `externalSqlFileMissing`.
    pub missing: bool,
}

/// What a surface reports about a tab's run state; the data-tab reuse policy and the close
/// confirmations read it. The workspace refreshes it from the surface (Task 2).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TabActivity {
    pub is_executing: bool,
    pub is_cancelling: bool,
    pub is_explaining: bool,
    /// `!!tab.txnSessionId`.
    pub has_txn_session: bool,
    /// P2.6 `pending_data_change_count`: the data grid's unsaved edits (`DG:3750-3758`). Vue's tab
    /// marker (`isTabDirty`) ignores them; the count is here for the close guard and the reuse policy.
    pub pending_changes: usize,
    pub has_draft: bool,
    pub has_result: bool,
    pub result_is_error: bool,
    pub has_results: bool,
}

/// One tab. `extra` carries the `QueryTab` / `SavedOpenTab` fields GPUI does not model, under their Vue
/// names (`tableMeta`, `objectBrowser`, `objectSource`, `mongoBucket`, `workspaceBranch`,
/// `structureDraft`, ...), so a restored Tauri tab keeps them.
#[derive(Clone)]
pub struct TabRecord {
    pub id: TabId,
    pub created_at: i64,
    pub title: String,
    pub custom_title: bool,
    pub connection_id: String,
    pub database: String,
    pub catalog: Option<String>,
    pub schema: Option<String>,
    pub mode: TabMode,
    pub pinned: bool,
    pub sql: String,
    pub original_sql: Option<String>,
    pub saved_sql_id: Option<String>,
    pub external: Option<ExternalLink>,
    /// `tableMeta.tableName` of a data tab.
    pub table_name: Option<String>,
    pub table_comment: Option<String>,
    pub extra: Map<String, Value>,
    pub activity: TabActivity,
}

impl TabRecord {
    /// A tab with empty content.
    pub fn blank(id: TabId, created_at: i64, connection_id: &str, database: &str, mode: TabMode) -> TabRecord {
        TabRecord {
            id,
            created_at,
            title: String::new(),
            custom_title: false,
            connection_id: connection_id.to_string(),
            database: database.to_string(),
            catalog: None,
            schema: None,
            mode,
            pinned: false,
            sql: String::new(),
            original_sql: None,
            saved_sql_id: None,
            external: None,
            table_name: None,
            table_comment: None,
            extra: Map::new(),
            activity: TabActivity::default(),
        }
    }

    /// `tab.externalSqlPath` (an empty path is not a link).
    pub fn external_path(&self) -> Option<&str> {
        self.external.as_ref().map(|link| link.path.as_str()).filter(|path| !path.is_empty())
    }

    fn extra_object(&self, key: &str) -> Option<&Map<String, Value>> {
        self.extra.get(key).and_then(Value::as_object)
    }

    /// `tab.objectSource` is present.
    pub fn has_object_source(&self) -> bool {
        self.extra_object("objectSource").is_some()
    }

    /// `tab.objectSource?.objectType`.
    pub fn object_source_type(&self) -> Option<&str> {
        self.extra_object("objectSource")?.get("objectType")?.as_str()
    }

    /// `tab.objectSource`, read from `extra` (P3.5 Task 6); `None` when absent or not readable.
    pub fn object_source(&self) -> Option<crate::object_source::tab::TabObjectSource> {
        let value = self.extra.get(crate::object_source::tab::OBJECT_SOURCE_KEY)?;
        serde_json::from_value(value.clone()).ok()
    }

    /// `tab.objectBrowser?.<key>` as a string.
    pub fn object_browser_str(&self, key: &str) -> Option<&str> {
        self.extra_object("objectBrowser")?.get(key)?.as_str()
    }

    /// `tab.objectBrowser?.<key> !== undefined`.
    pub fn object_browser_has(&self, key: &str) -> bool {
        self.extra_object("objectBrowser").and_then(|browser| browser.get(key)).is_some_and(|value| !value.is_null())
    }

    /// `tab.mongoBucket?.bucketName`.
    pub fn mongo_bucket_name(&self) -> Option<&str> {
        self.extra_object("mongoBucket")?.get("bucketName")?.as_str()
    }

    /// `tab.workspaceBranch`.
    pub fn workspace_branch(&self) -> Option<&str> {
        self.extra.get("workspaceBranch")?.as_str()
    }

    /// `tab.tableMeta?.schema`; a GPUI-opened data tab keeps its schema on `schema`.
    pub fn table_meta_schema(&self) -> Option<&str> {
        match self.extra_object("tableMeta") {
            Some(meta) => meta.get("schema").and_then(Value::as_str),
            None => self.schema.as_deref(),
        }
    }

    /// `tab.tableMeta?.tableType`.
    pub fn table_type(&self) -> Option<&str> {
        self.extra_object("tableMeta")?.get("tableType")?.as_str()
    }
}

/// Ids, mode and flags only: never SQL text or result values.
impl fmt::Debug for TabRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TabRecord")
            .field("id", &self.id)
            .field("mode", &self.mode.as_str())
            .field("connection_id", &self.connection_id)
            .field("database", &self.database)
            .field("pinned", &self.pinned)
            .field("sql_len", &self.sql.len())
            .finish_non_exhaustive()
    }
}

/// An editor group (`EditorGroup`): its tabs in display order and its active tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupState {
    pub id: String,
    pub tab_ids: Vec<TabId>,
    pub active_tab_id: Option<TabId>,
}

/// `orientation`: Split Right is `Vertical`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Orientation {
    Vertical,
    Horizontal,
}

#[derive(Clone, Debug)]
pub struct RegisterOptions {
    /// `options.activate !== false`.
    pub activate: bool,
    /// `options.insertAfterTabId`.
    pub insert_after: Option<TabId>,
}

impl Default for RegisterOptions {
    fn default() -> Self {
        RegisterOptions { activate: true, insert_after: None }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseKind {
    Others,
    Left,
    Right,
    All,
}

/// What a rename asks of the SQL Library (Task 9).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenameEffect {
    /// Only the tab changed.
    Renamed,
    /// The tab is a saved SQL file: rename the library entry to `name` (`.sql` appended). Vue skips the
    /// call when the stored name already equals it, and restores the old title when the call fails.
    SavedSql { id: String, name: String },
}

/// `ensureSqlExtension` (`lib/savedSql/savedSqlFileName.ts`): trim, then `.sql` unless it ends with it
/// (any case).
pub fn ensure_sql_extension(name: &str) -> String {
    let trimmed = js_trim(name);
    if trimmed.is_empty() {
        return String::new();
    }
    let n = trimmed.len();
    if n >= 4 && trimmed.is_char_boundary(n - 4) && trimmed[n - 4..].eq_ignore_ascii_case(".sql") {
        trimmed.to_string()
    } else {
        format!("{trimmed}.sql")
    }
}

/// `closeOtherTabsState` (`lib/tabs/tabCloseActions.ts:10-14`): the tabs left and the active tab after
/// closing every tab but `target`; an unknown target changes nothing.
pub fn close_others_state(tab_ids: &[TabId], active: Option<&str>, target: &str) -> (Vec<TabId>, Option<TabId>) {
    if tab_ids.iter().any(|id| id == target) {
        (vec![target.to_string()], Some(target.to_string()))
    } else {
        (tab_ids.to_vec(), active.map(str::to_string))
    }
}

/// `closeAllTabsState` (`lib/tabs/tabCloseActions.ts:16-18`): no tabs, no active tab.
pub fn close_all_state() -> (Vec<TabId>, Option<TabId>) {
    (Vec::new(), None)
}

#[derive(Clone, Debug)]
pub struct TabStore {
    pub(super) tabs: Vec<TabRecord>,
    pub(super) groups: Vec<GroupState>,
    pub(super) focused_group_id: String,
    pub(super) active_tab_id: Option<TabId>,
    pub(super) orientation: Orientation,
    pub(super) sizes: Vec<f64>,
    /// `activeTabHistory`: most recently activated last.
    pub(super) history: Vec<TabId>,
}

impl Default for TabStore {
    fn default() -> Self {
        TabStore::new()
    }
}

impl TabStore {
    pub fn new() -> Self {
        TabStore {
            tabs: Vec::new(),
            groups: vec![GroupState { id: "main".into(), tab_ids: Vec::new(), active_tab_id: None }],
            focused_group_id: "main".into(),
            active_tab_id: None,
            orientation: Orientation::Vertical,
            sizes: vec![100.0],
            history: Vec::new(),
        }
    }

    pub fn tabs(&self) -> &[TabRecord] {
        &self.tabs
    }

    pub fn tab(&self, id: &str) -> Option<&TabRecord> {
        self.tabs.iter().find(|tab| tab.id == id)
    }

    pub fn tab_mut(&mut self, id: &str) -> Option<&mut TabRecord> {
        self.tabs.iter_mut().find(|tab| tab.id == id)
    }

    pub fn groups(&self) -> &[GroupState] {
        &self.groups
    }

    pub fn focused_group_id(&self) -> &str {
        &self.focused_group_id
    }

    pub fn active_tab_id(&self) -> Option<&str> {
        self.active_tab_id.as_deref()
    }

    pub fn orientation(&self) -> Orientation {
        self.orientation
    }

    pub fn sizes(&self) -> &[f64] {
        &self.sizes
    }

    /// `activeTabHistory` (`recentTabIds`), oldest first.
    pub fn recent_tab_ids(&self) -> &[TabId] {
        &self.history
    }

    /// `groupForTab`.
    pub fn group_of(&self, tab_id: &str) -> Option<&GroupState> {
        self.groups.iter().find(|group| group.tab_ids.iter().any(|id| id == tab_id))
    }

    /// Test hook for the menu shape tests: an empty extra group (Task 5 adds the real split).
    #[cfg(test)]
    pub(crate) fn push_empty_group_for_test(&mut self, id: String) {
        self.groups.push(GroupState { id, tab_ids: Vec::new(), active_tab_id: None });
    }

    pub(super) fn focused_index(&self) -> usize {
        self.groups.iter().position(|group| group.id == self.focused_group_id).unwrap_or(0)
    }

    pub(super) fn is_pinned(&self, id: &str) -> bool {
        self.tab(id).is_some_and(|tab| tab.pinned)
    }

    /// `activeTabId.value = id` plus the `rememberActiveTab` watcher (`QS:7480-7490`): it fires only
    /// when the value changes.
    pub(super) fn set_active(&mut self, id: Option<TabId>) {
        if self.active_tab_id == id {
            return;
        }
        if let Some(id) = &id {
            if self.tabs.iter().any(|tab| &tab.id == id) {
                self.history.retain(|seen| seen != id);
                self.history.push(id.clone());
            }
        }
        self.active_tab_id = id;
    }

    /// `registerOpenTab` (`QS:1058-1084`): the tab joins the focused group and, unless told not to,
    /// becomes that group's and the global active tab. With `insert_after` the tab sits after that
    /// anchor in the global list; in the group it goes after the anchor and behind the pinned block
    /// (a fresh tab is never pinned). An anchor that is not open appends.
    pub fn register(&mut self, tab: TabRecord, opts: RegisterOptions) -> TabId {
        let id = tab.id.clone();
        if self.tab(&id).is_some() {
            if opts.activate {
                self.activate(&id);
            }
            return id;
        }
        let anchor_index =
            opts.insert_after.as_deref().and_then(|anchor| self.tabs.iter().position(|t| t.id == anchor));
        let pinned = tab.pinned;
        match anchor_index {
            Some(index) => self.tabs.insert(index + 1, tab),
            None => self.tabs.push(tab),
        }
        let group_index = self.focused_index();
        if !self.groups[group_index].tab_ids.contains(&id) {
            let group_anchor = opts
                .insert_after
                .as_deref()
                .and_then(|anchor| self.groups[group_index].tab_ids.iter().position(|t| t == anchor));
            match group_anchor {
                Some(anchor) => {
                    let pinned_count =
                        self.groups[group_index].tab_ids.iter().filter(|tab_id| self.is_pinned(tab_id)).count();
                    let at = if pinned { anchor + 1 } else { (anchor + 1).max(pinned_count) };
                    self.groups[group_index].tab_ids.insert(at, id.clone());
                }
                None => self.groups[group_index].tab_ids.push(id.clone()),
            }
        }
        if opts.activate {
            self.activate(&id);
        }
        id
    }

    /// `activateTab` (`QS:1019-1032`): false when no group owns the tab.
    pub fn activate(&mut self, id: &str) -> bool {
        let Some(owner) = self.groups.iter_mut().find(|group| group.tab_ids.iter().any(|t| t == id)) else {
            return false;
        };
        owner.active_tab_id = Some(id.to_string());
        self.focused_group_id = owner.id.clone();
        self.set_active(Some(id.to_string()));
        true
    }

    /// `findTabByIdentity` (`QS:2511-2516`): the tab `createTab` reuses for the same title.
    pub fn find_by_identity(
        &self,
        connection_id: &str,
        database: &str,
        title: &str,
        mode: &TabMode,
        schema: Option<&str>,
        catalog: Option<&str>,
    ) -> Option<&TabRecord> {
        if mode.as_str() == "meilisearch-system" {
            return self.tabs.iter().find(|tab| tab.connection_id == connection_id && &tab.mode == mode);
        }
        self.tabs.iter().find(|tab| {
            tab.connection_id == connection_id
                && tab.database == database
                && tab.title == title
                && &tab.mode == mode
                && tab.schema.as_deref().unwrap_or("") == schema.unwrap_or("")
                && tab.catalog.as_deref().unwrap_or("") == catalog.unwrap_or("")
        })
    }

    /// `closeTab`, model part (`QS:3480-3507`): the tab leaves `tabs` and its group. If it was the
    /// group's active tab, the next one is the most recently active tab of that group, else the
    /// neighbour at the same index. An emptied group other than the last one is removed. The global
    /// active tab follows the focused group.
    pub fn remove(&mut self, id: &str) -> Option<TabRecord> {
        let index = self.tabs.iter().position(|tab| tab.id == id)?;
        let owner_index = self.groups.iter().position(|group| group.tab_ids.iter().any(|t| t == id));
        let index_in_group = owner_index.and_then(|g| self.groups[g].tab_ids.iter().position(|t| t == id));
        let was_owner_active = owner_index.is_some_and(|g| self.groups[g].active_tab_id.as_deref() == Some(id));
        let was_global_active = self.active_tab_id.as_deref() == Some(id);

        let removed = self.tabs.remove(index);
        self.history.retain(|seen| seen != id);

        if let Some(g) = owner_index {
            self.groups[g].tab_ids.retain(|t| t != id);
            if was_owner_active {
                let ids = &self.groups[g].tab_ids;
                let recent = self.history.iter().rev().find(|seen| ids.contains(seen)).cloned();
                let neighbour = || match ids.len() {
                    0 => None,
                    len => ids.get(index_in_group.unwrap_or(0).min(len - 1)).cloned(),
                };
                let next = recent.or_else(neighbour);
                self.groups[g].active_tab_id = next;
            }
            if self.groups[g].tab_ids.is_empty() && self.groups.len() > 1 {
                let owner_id = self.groups[g].id.clone();
                self.groups.remove(g);
                if self.focused_group_id == owner_id {
                    self.focused_group_id = self.groups.first().map_or_else(|| "main".to_string(), |g| g.id.clone());
                }
                self.repair_group_sizes();
            }
        }

        if was_global_active {
            let next = self.groups.get(self.focused_index()).and_then(|group| group.active_tab_id.clone());
            self.set_active(next);
        }
        Some(removed)
    }

    /// `repairGroupSizes` (`QS:950-965`).
    pub(super) fn repair_group_sizes(&mut self) {
        let count = self.groups.len();
        let even = |count: usize| -> Vec<f64> {
            let each = (100 / count) as f64;
            (0..count).map(|i| if i == count - 1 { 100.0 - each * (count - 1) as f64 } else { each }).collect()
        };
        let valid = self.sizes.len() == count && self.sizes.iter().all(|size| size.is_finite() && *size > 0.0);
        if !valid {
            self.sizes = even(count);
            return;
        }
        let total: f64 = self.sizes.iter().sum();
        if total <= 0.0 {
            self.sizes = even(count);
        } else if (total - 100.0).abs() > 0.01 {
            self.sizes = self.sizes.iter().map(|size| size / total * 100.0).collect();
        }
    }

    /// `togglePinnedTab` (`QS:4413-4425`): `tabs` and the owner group keep pinned tabs first, each
    /// block in its previous order.
    pub fn toggle_pinned(&mut self, id: &str) {
        let Some(tab) = self.tab_mut(id) else { return };
        tab.pinned = !tab.pinned;
        self.tabs.sort_by_key(|tab| !tab.pinned);
        let Some(owner) = self.groups.iter().position(|group| group.tab_ids.iter().any(|t| t == id)) else {
            return;
        };
        let mut ids = std::mem::take(&mut self.groups[owner].tab_ids);
        ids.sort_by_key(|tab_id| !self.is_pinned(tab_id));
        self.groups[owner].tab_ids = ids;
    }

    /// `renameTab` (`QS:4284-4304`): only a query tab with a non-blank name. The tab gets
    /// `customTitle`; a saved-SQL tab's name gets `.sql`, and the library rename is returned.
    pub fn rename(&mut self, id: &str, title: &str) -> Option<RenameEffect> {
        let trimmed = js_trim(title);
        if trimmed.is_empty() {
            return None;
        }
        let tab = self.tab_mut(id)?;
        if tab.mode != TabMode::Query {
            return None;
        }
        let name = if tab.saved_sql_id.is_some() { ensure_sql_extension(trimmed) } else { trimmed.to_string() };
        tab.title = name.clone();
        tab.custom_title = true;
        Some(match &tab.saved_sql_id {
            Some(saved) => RenameEffect::SavedSql { id: saved.clone(), name },
            None => RenameEffect::Renamed,
        })
    }

    /// `duplicateTab` (`QS:3730-3818`): a copy of the target and content, not of the file or library
    /// link, results or run state; unpinned, `originalSql` empty. It sits right after the original, in
    /// `tabs` and in the owner group, and becomes active.
    pub fn duplicate(&mut self, id: &str, new_id: TabId, now: i64) -> Option<TabId> {
        let index = self.tabs.iter().position(|tab| tab.id == id)?;
        let original = &self.tabs[index];
        let mut extra = original.extra.clone();
        for key in ["editorViewport", "editorSelection"] {
            extra.remove(key);
        }
        let copy = TabRecord {
            id: new_id.clone(),
            created_at: now,
            title: original.title.clone(),
            custom_title: original.custom_title,
            connection_id: original.connection_id.clone(),
            database: original.database.clone(),
            catalog: original.catalog.clone(),
            schema: original.schema.clone(),
            mode: original.mode.clone(),
            pinned: false,
            sql: original.sql.clone(),
            original_sql: Some(String::new()),
            saved_sql_id: None,
            external: None,
            table_name: original.table_name.clone(),
            table_comment: original.table_comment.clone(),
            extra,
            activity: TabActivity::default(),
        };
        self.tabs.insert(index + 1, copy);
        if let Some(owner) = self.groups.iter().position(|group| group.tab_ids.iter().any(|t| t == id)) {
            let at = self.groups[owner].tab_ids.iter().position(|t| t == id).map_or(0, |i| i + 1);
            self.groups[owner].tab_ids.insert(at, new_id.clone());
            self.groups[owner].active_tab_id = Some(new_id.clone());
            self.focused_group_id = self.groups[owner].id.clone();
        }
        self.set_active(Some(new_id.clone()));
        Some(new_id)
    }

    /// `isTabDirty` (`QS:3192-3201`): a structure tab with a draft that is not marked clean; a query tab
    /// that has content (or a file or a saved copy) and differs from `originalSql`, or is saved
    /// without one. Every other mode is never dirty (the data grid's pending edits do not mark the
    /// tab in Vue; see [`TabActivity::pending_changes`]).
    pub fn is_dirty(&self, id: &str) -> bool {
        self.tab(id).is_some_and(tab_is_dirty)
    }

    /// The tab ids a tab-menu close action removes (`closeOtherTabsInGroup`, `closeAllTabsInGroup`,
    /// and the left / right sets of `EditorGroupTabBar.vue:1043-1053`). Everything stays within the
    /// target's pinned or regular section. Others and All walk the owner group; Left and Right walk
    /// `display_order` (the pane's order, which a sort mode may change). All includes the target.
    pub fn close_set(&self, target: &str, kind: CloseKind, display_order: &[TabId]) -> Vec<TabId> {
        let Some(target_tab) = self.tab(target) else { return Vec::new() };
        let same_section = |id: &TabId| self.tab(id).is_some_and(|tab| tab.pinned == target_tab.pinned);
        match kind {
            CloseKind::Others | CloseKind::All => {
                let Some(group) = self.group_of(target) else { return Vec::new() };
                group
                    .tab_ids
                    .iter()
                    .filter(|id| same_section(id) && (kind == CloseKind::All || id.as_str() != target))
                    .cloned()
                    .collect()
            }
            CloseKind::Left | CloseKind::Right => {
                let section: Vec<&TabId> = display_order.iter().filter(|id| same_section(id)).collect();
                let Some(at) = section.iter().position(|id| id.as_str() == target) else { return Vec::new() };
                let part = if kind == CloseKind::Left { &section[..at] } else { &section[at + 1..] };
                part.iter().map(|id| (*id).clone()).collect()
            }
        }
    }

    /// `activateAdjacentTab` (`App.vue:2984-2995`): walks the global `tabs` array, wraps, and needs two
    /// tabs. With no active tab the first (forward) or last (back) tab is chosen.
    pub fn adjacent(&self, step: i32) -> Option<TabId> {
        let count = self.tabs.len();
        if count < 2 {
            return None;
        }
        let current = self.active_tab_id.as_deref().and_then(|id| self.tabs.iter().position(|tab| tab.id == id));
        let next = match current {
            None if step > 0 => 0,
            None => count - 1,
            Some(current) => (current as i64 + step as i64).rem_euclid(count as i64) as usize,
        };
        self.tabs.get(next).map(|tab| tab.id.clone())
    }

    /// `activateTabByIndex` (`App.vue:2979-2982`): an index into the global `tabs` array.
    pub fn by_index(&self, n: usize) -> Option<TabId> {
        self.tabs.get(n).map(|tab| tab.id.clone())
    }

    /// The `n` of the next `query_<n>` name: `tabs.length + 1` (`createTab`, `QS:2541`).
    pub fn next_query_index(&self) -> u32 {
        self.tabs.len() as u32 + 1
    }

    /// `hasDirtyTabs` (`QS:3204`).
    pub fn has_dirty_tabs(&self) -> bool {
        self.tabs.iter().any(tab_is_dirty)
    }

    /// P2.6's pending edit count for a data tab (`pending_data_change_count`), set by the workspace
    /// from `DataGridEvent::PendingChanged`.
    pub fn set_pending_changes(&mut self, id: &str, count: usize) {
        if let Some(tab) = self.tab_mut(id) {
            tab.activity.pending_changes = count;
        }
    }

    pub fn pending_changes(&self, id: &str) -> usize {
        self.tab(id).map_or(0, |tab| tab.activity.pending_changes)
    }

    /// The open tabs as the data-tab reuse policy reads them (`table_data/open_policy.rs`).
    pub fn data_tab_infos(&self) -> Vec<DataTabInfo> {
        self.tabs.iter().map(data_tab_info).collect()
    }

    /// `findExistingDataTabCandidate` over the store (the rules live in `open_policy`): the tab to
    /// reuse for `target`, and why.
    pub fn find_reusable_data_tab(
        &self,
        target: &DataTabTarget,
        mode: OpenMode,
        reuse: DataTabReuseMode,
    ) -> Option<(TabId, ExistingMatch)> {
        let infos = self.data_tab_infos();
        let (index, why) = find_existing_data_tab(&infos, target, mode, reuse, self.active_tab_id.as_deref())?;
        Some((infos[index].id.clone(), why))
    }
}

fn tab_is_dirty(tab: &TabRecord) -> bool {
    match &tab.mode {
        TabMode::Structure => {
            // Legacy persisted drafts predate the dirty flag: dirty unless it says `false`.
            tab.extra
                .get("structureDraft")
                .is_some_and(|draft| !draft.is_null() && draft.get("dirty") != Some(&Value::Bool(false)))
        }
        TabMode::Query => {
            if tab.external_path().is_none()
                && js_trim(&tab.sql).is_empty()
                && !(tab.saved_sql_id.is_some() && tab.original_sql.is_some())
            {
                return false;
            }
            match &tab.original_sql {
                None => tab.saved_sql_id.is_some(),
                Some(original) => &tab.sql != original,
            }
        }
        _ => false,
    }
}

fn data_tab_info(tab: &TabRecord) -> DataTabInfo {
    let meta = tab.table_name.as_ref().map(|name| TabMetaIdentity {
        table_name: name.clone(),
        schema: tab.table_meta_schema().map(str::to_string),
        catalog: tab.catalog.clone(),
    });
    DataTabInfo {
        id: tab.id.clone(),
        is_data: tab.mode == TabMode::Data,
        connection_id: tab.connection_id.clone(),
        database: tab.database.clone(),
        catalog: tab.catalog.clone(),
        schema: tab.schema.clone(),
        title: tab.title.clone(),
        meta,
        pinned: tab.pinned,
        is_executing: tab.activity.is_executing,
        is_cancelling: tab.activity.is_cancelling,
        is_explaining: tab.activity.is_explaining,
        has_txn_session: tab.activity.has_txn_session,
        pending_changes: tab.activity.pending_changes,
        has_draft: tab.activity.has_draft,
        has_result: tab.activity.has_result,
        result_is_error: tab.activity.result_is_error,
        has_results: tab.activity.has_results,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(id: &str) -> TabRecord {
        let mut tab = TabRecord::blank(id.into(), 1, "c1", "app", TabMode::Query);
        tab.title = id.into();
        tab
    }

    fn pinned(id: &str) -> TabRecord {
        TabRecord { pinned: true, ..query(id) }
    }

    fn store(ids: &[&str]) -> TabStore {
        let mut store = TabStore::new();
        for id in ids {
            store.register(query(id), RegisterOptions::default());
        }
        store
    }

    fn ids(store: &TabStore) -> Vec<&str> {
        store.tabs().iter().map(|tab| tab.id.as_str()).collect()
    }

    fn group_ids(store: &TabStore) -> Vec<&str> {
        store.groups()[0].tab_ids.iter().map(String::as_str).collect()
    }

    // QS:1058-1084; queryStore.switchTab.spec.ts:73-93.
    #[test]
    fn register_inserts_after_anchor_behind_pins() {
        let mut s = TabStore::new();
        s.register(pinned("p1"), RegisterOptions::default());
        s.register(query("a"), RegisterOptions::default());
        s.register(query("b"), RegisterOptions::default());
        // Anchored on the pinned tab: global order follows the anchor, the group keeps the pinned block first.
        s.register(query("n1"), RegisterOptions { activate: true, insert_after: Some("p1".into()) });
        assert_eq!(ids(&s), ["p1", "n1", "a", "b"]);
        assert_eq!(group_ids(&s), ["p1", "n1", "a", "b"]);
        // Anchored on a regular tab.
        s.register(query("n2"), RegisterOptions { activate: false, insert_after: Some("a".into()) });
        assert_eq!(group_ids(&s), ["p1", "n1", "a", "n2", "b"]);
        assert_eq!(s.active_tab_id(), Some("n1"));
        // Two pins ahead of the anchor index: the new tab still lands behind both.
        let mut s = TabStore::new();
        s.register(query("x"), RegisterOptions::default());
        s.register(pinned("p1"), RegisterOptions::default());
        s.register(pinned("p2"), RegisterOptions::default());
        s.toggle_pinned("p1");
        s.toggle_pinned("p1");
        s.register(query("n"), RegisterOptions { activate: true, insert_after: Some("x".into()) });
        let pins = group_ids(&s).iter().take_while(|id| s.tab(id).unwrap().pinned).count();
        assert_eq!(pins, 2);
        assert!(group_ids(&s).iter().position(|id| *id == "n").unwrap() >= pins);
        // An anchor that is not open appends (spec :85-93).
        let mut s = store(&["a"]);
        s.register(query("d"), RegisterOptions { activate: true, insert_after: Some("missing".into()) });
        assert_eq!(ids(&s), ["a", "d"]);
        // Plain registration appends and activates; activation is remembered.
        let s = store(&["a", "b", "c"]);
        assert_eq!(ids(&s), ["a", "b", "c"]);
        assert_eq!(s.active_tab_id(), Some("c"));
        assert_eq!(s.groups()[0].active_tab_id.as_deref(), Some("c"));
        assert_eq!(s.recent_tab_ids(), ["a", "b", "c"]);
    }

    // The spec's "inserts only when explicitly requested": a default registration appends.
    #[test]
    fn register_appends_unless_anchored() {
        let mut s = store(&["first", "trailing"]);
        s.activate("first");
        s.register(query("data"), RegisterOptions { activate: true, insert_after: Some("first".into()) });
        s.register(query("appended"), RegisterOptions::default());
        assert_eq!(ids(&s), ["first", "data", "trailing", "appended"]);
    }

    // QS:3480-3507.
    #[test]
    fn close_activates_most_recent_in_group_then_neighbour() {
        let mut s = store(&["a", "b", "c", "d"]);
        s.activate("b");
        s.activate("d");
        // History (oldest first) is now a b c d b d -> a c b d; closing d goes to b.
        assert_eq!(s.remove("d").map(|t| t.id), Some("d".into()));
        assert_eq!(s.active_tab_id(), Some("b"));
        assert_eq!(s.groups()[0].active_tab_id.as_deref(), Some("b"));
        // A closed tab that is not active leaves the active alone.
        s.remove("a");
        assert_eq!(s.active_tab_id(), Some("b"));
        // No usable history: the neighbour at the same index (then the last one).
        let mut s = store(&["a", "b", "c"]);
        s.history.clear();
        s.activate("b");
        s.history.clear();
        s.remove("b");
        assert_eq!(s.active_tab_id(), Some("c"));
        s.history.clear();
        s.remove("c");
        assert_eq!(s.active_tab_id(), Some("a"));
        s.remove("a");
        assert_eq!(s.active_tab_id(), None);
        assert_eq!(s.groups().len(), 1);
        assert!(s.remove("a").is_none());
    }

    #[test]
    fn close_removes_emptied_secondary_group_and_refocuses() {
        let mut s = store(&["a", "b"]);
        // Task 5 owns splitting; build the state directly.
        s.groups.push(GroupState { id: "g2".into(), tab_ids: vec!["b".into()], active_tab_id: Some("b".into()) });
        s.groups[0].tab_ids = vec!["a".into()];
        s.groups[0].active_tab_id = Some("a".into());
        s.sizes = vec![50.0, 50.0];
        s.focused_group_id = "g2".into();
        s.activate("b");
        s.remove("b");
        assert_eq!(s.groups().len(), 1);
        assert_eq!(s.focused_group_id(), "main");
        assert_eq!(s.active_tab_id(), Some("a"));
        assert_eq!(s.sizes(), [100.0]);
    }

    // QS:4413-4425.
    #[test]
    fn toggle_pin_moves_to_pinned_block() {
        let mut s = store(&["a", "b", "c"]);
        s.toggle_pinned("c");
        assert_eq!(ids(&s), ["c", "a", "b"]);
        assert_eq!(group_ids(&s), ["c", "a", "b"]);
        s.toggle_pinned("b");
        assert_eq!(ids(&s), ["c", "b", "a"]);
        s.toggle_pinned("c");
        // `orderPinnedFirst` is a stable partition: unpinned `c` stays ahead of `a`.
        assert_eq!(ids(&s), ["b", "c", "a"]);
        assert_eq!(group_ids(&s), ["b", "c", "a"]);
        s.toggle_pinned("missing");
    }

    // QS:4284-4304 and ensureSqlExtension.
    #[test]
    fn rename_appends_sql_for_saved_tab() {
        let mut s = store(&["a", "b"]);
        s.tab_mut("b").unwrap().saved_sql_id = Some("s1".into());
        assert_eq!(s.rename("a", "  Report  "), Some(RenameEffect::Renamed));
        assert_eq!(s.tab("a").unwrap().title, "Report");
        assert!(s.tab("a").unwrap().custom_title);
        assert_eq!(
            s.rename("b", "monthly"),
            Some(RenameEffect::SavedSql { id: "s1".into(), name: "monthly.sql".into() })
        );
        assert_eq!(s.tab("b").unwrap().title, "monthly.sql");
        assert_eq!(s.rename("b", "x.SQL"), Some(RenameEffect::SavedSql { id: "s1".into(), name: "x.SQL".into() }));
        assert_eq!(s.rename("a", "   "), None);
        assert_eq!(s.rename("zz", "x"), None);
        s.tab_mut("a").unwrap().mode = TabMode::Data;
        assert_eq!(s.rename("a", "x"), None);
        assert_eq!(ensure_sql_extension(" a "), "a.sql");
        assert_eq!(ensure_sql_extension("  "), "");
    }

    // QS:3730-3818; queryStore.switchTab.spec.ts:121-129.
    #[test]
    fn duplicate_copies_sql_and_target_not_links() {
        let mut s = store(&["a", "b"]);
        {
            let a = s.tab_mut("a").unwrap();
            a.sql = "SELECT 1".into();
            a.original_sql = Some("SELECT 1".into());
            a.catalog = Some("paimon_catalog".into());
            a.schema = Some("public".into());
            a.saved_sql_id = Some("s1".into());
            a.external =
                Some(ExternalLink { path: "/x.sql".into(), version: None, ignored_version: None, missing: false });
            a.pinned = true;
            a.custom_title = true;
            a.extra.insert("editorViewport".into(), Value::from(3));
            a.extra.insert("objectBrowser".into(), serde_json::json!({ "schema": "s" }));
        }
        s.toggle_pinned("a");
        s.toggle_pinned("a");
        assert_eq!(s.duplicate("a", "a2".into(), 99), Some("a2".into()));
        assert_eq!(ids(&s), ["a", "a2", "b"]);
        assert_eq!(group_ids(&s), ["a", "a2", "b"]);
        let copy = s.tab("a2").unwrap();
        assert_eq!(
            (copy.sql.as_str(), copy.catalog.as_deref(), copy.schema.as_deref()),
            ("SELECT 1", Some("paimon_catalog"), Some("public"))
        );
        assert_eq!(copy.original_sql.as_deref(), Some(""));
        assert!(copy.saved_sql_id.is_none() && copy.external.is_none() && !copy.pinned);
        assert!(copy.custom_title);
        assert_eq!(copy.created_at, 99);
        assert!(copy.extra.contains_key("objectBrowser") && !copy.extra.contains_key("editorViewport"));
        assert_eq!(s.active_tab_id(), Some("a2"));
        assert_eq!(s.groups()[0].active_tab_id.as_deref(), Some("a2"));
        assert!(s.duplicate("zz", "n".into(), 1).is_none());
    }

    // QS:3192-3201.
    #[test]
    fn dirty_rules() {
        let mut s =
            store(&["empty", "typed", "saved-no-orig", "saved-clean", "saved-edited", "file", "data", "structure"]);
        s.tab_mut("typed").unwrap().sql = "select 1".into();
        {
            let t = s.tab_mut("saved-no-orig").unwrap();
            t.saved_sql_id = Some("s".into());
            t.sql = "select 1".into();
        }
        {
            let t = s.tab_mut("saved-clean").unwrap();
            t.saved_sql_id = Some("s".into());
            t.sql = "a".into();
            t.original_sql = Some("a".into());
        }
        {
            let t = s.tab_mut("saved-edited").unwrap();
            t.saved_sql_id = Some("s".into());
            t.sql = "b".into();
            t.original_sql = Some("a".into());
        }
        s.tab_mut("file").unwrap().external =
            Some(ExternalLink { path: "/f.sql".into(), version: None, ignored_version: None, missing: false });
        s.tab_mut("data").unwrap().mode = TabMode::Data;
        s.tab_mut("data").unwrap().sql = "edited".into();
        s.tab_mut("structure").unwrap().mode = TabMode::Structure;

        // Empty unsaved tab: clean, also with whitespace only.
        assert!(!s.is_dirty("empty"));
        s.tab_mut("empty").unwrap().sql = " \n\t".into();
        assert!(!s.is_dirty("empty"));
        // Content without originalSql and no library link: not dirty (undefined original, not saved).
        assert!(!s.is_dirty("typed"));
        s.tab_mut("typed").unwrap().original_sql = Some(String::new());
        assert!(s.is_dirty("typed"));
        // A saved tab without originalSql is dirty.
        assert!(s.is_dirty("saved-no-orig"));
        assert!(!s.is_dirty("saved-clean"));
        assert!(s.is_dirty("saved-edited"));
        // A linked file with no text and no original is still checked: originalSql undefined and not saved -> clean.
        assert!(!s.is_dirty("file"));
        s.tab_mut("file").unwrap().original_sql = Some("x".into());
        assert!(s.is_dirty("file"));
        // Non-query tabs follow Vue: data never dirty (pending edits are tracked separately); structure by draft.
        assert!(!s.is_dirty("data"));
        s.set_pending_changes("data", 3);
        assert!(!s.is_dirty("data"));
        assert_eq!(s.pending_changes("data"), 3);
        assert!(!s.is_dirty("structure"));
        s.tab_mut("structure").unwrap().extra.insert("structureDraft".into(), serde_json::json!({}));
        assert!(s.is_dirty("structure"), "legacy drafts without the flag are dirty");
        s.tab_mut("structure").unwrap().extra.insert("structureDraft".into(), serde_json::json!({ "dirty": false }));
        assert!(!s.is_dirty("structure"));
        s.tab_mut("structure").unwrap().extra.insert("structureDraft".into(), serde_json::json!({ "dirty": true }));
        assert!(s.is_dirty("structure"));
        assert!(!s.is_dirty("missing"));
        assert!(s.has_dirty_tabs());
    }

    // EditorGroupTabBar.vue:1043-1053; QS:3625-3647.
    #[test]
    fn close_sets_stay_within_section_in_display_order() {
        let mut s = store(&["a", "b", "c", "d", "e"]);
        s.toggle_pinned("d");
        s.toggle_pinned("e");
        // tabs / group order: d e a b c (pinned d e).
        let order: Vec<TabId> = ["e", "d", "c", "b", "a"].iter().map(|id| id.to_string()).collect(); // a sort mode reversed the strip
        assert_eq!(s.close_set("b", CloseKind::Others, &[]), ["a", "c"]);
        assert_eq!(s.close_set("b", CloseKind::All, &[]), ["a", "b", "c"]);
        assert_eq!(s.close_set("d", CloseKind::Others, &[]), ["e"]);
        assert_eq!(s.close_set("d", CloseKind::All, &[]), ["d", "e"]);
        // Left and Right use the display order, inside the section.
        assert_eq!(s.close_set("b", CloseKind::Left, &order), ["c"]);
        assert_eq!(s.close_set("b", CloseKind::Right, &order), ["a"]);
        assert_eq!(s.close_set("e", CloseKind::Left, &order), Vec::<TabId>::new());
        assert_eq!(s.close_set("e", CloseKind::Right, &order), ["d"]);
        assert_eq!(s.close_set("zz", CloseKind::All, &order), Vec::<TabId>::new());
        assert_eq!(s.close_set("b", CloseKind::Left, &["a".to_string()]), Vec::<TabId>::new());
    }

    // App.vue:2984-2995.
    #[test]
    fn adjacent_cycles_global_array_and_wraps() {
        let mut s = store(&["a", "b", "c"]);
        s.activate("b");
        assert_eq!(s.adjacent(1).as_deref(), Some("c"));
        assert_eq!(s.adjacent(-1).as_deref(), Some("a"));
        s.activate("c");
        assert_eq!(s.adjacent(1).as_deref(), Some("a"));
        s.activate("a");
        assert_eq!(s.adjacent(-1).as_deref(), Some("c"));
        // No active tab: first / last.
        s.active_tab_id = None;
        assert_eq!(s.adjacent(1).as_deref(), Some("a"));
        assert_eq!(s.adjacent(-1).as_deref(), Some("c"));
        // Fewer than two tabs.
        assert_eq!(store(&["a"]).adjacent(1), None);
        assert_eq!(TabStore::new().adjacent(1), None);
    }

    #[test]
    fn by_index_uses_global_array() {
        let mut s = store(&["a", "b", "c"]);
        s.toggle_pinned("c");
        assert_eq!(s.by_index(0).as_deref(), Some("c"));
        assert_eq!(s.by_index(2).as_deref(), Some("b"));
        assert_eq!(s.by_index(3), None);
    }

    // QS:2541.
    #[test]
    fn next_query_index_counts_up() {
        let mut s = TabStore::new();
        assert_eq!(s.next_query_index(), 1);
        s.register(query("a"), RegisterOptions::default());
        assert_eq!(s.next_query_index(), 2);
        s.register(query("b"), RegisterOptions::default());
        assert_eq!(s.next_query_index(), 3);
        s.remove("a");
        assert_eq!(s.next_query_index(), 2);
    }

    // queryStore.switchTab.spec.ts:111-119.
    #[test]
    fn same_title_in_different_catalogs_is_distinct() {
        let mut s = TabStore::new();
        for (id, catalog) in [("t1", "paimon_catalog"), ("t2", "internal")] {
            let mut tab = query(id);
            tab.title = "events".into();
            tab.database = "bi".into();
            tab.catalog = Some(catalog.into());
            s.register(tab, RegisterOptions::default());
        }
        let find =
            |catalog| s.find_by_identity("c1", "bi", "events", &TabMode::Query, None, catalog).map(|t| t.id.clone());
        assert_eq!(find(Some("paimon_catalog")).as_deref(), Some("t1"));
        assert_eq!(find(Some("internal")).as_deref(), Some("t2"));
        assert_eq!(find(None), None);
    }

    #[test]
    fn activate_reports_unowned_tabs_and_ids_are_uuids() {
        let mut s = store(&["a"]);
        assert!(!s.activate("zz"));
        assert!(s.activate("a"));
        let id = new_tab_id();
        assert_eq!(id.len(), 36);
        assert_ne!(id, new_tab_id());
    }

    // The P2.6 reuse rules run over the store (open_policy.rs owns them).
    #[test]
    fn data_tabs_reuse_through_the_open_policy() {
        let mut s = store(&["q"]);
        let mut data = TabRecord::blank("d".into(), 1, "c1", "app", TabMode::Data);
        data.title = "users".into();
        data.table_name = Some("users".into());
        data.schema = Some("public".into());
        data.activity.has_result = true;
        s.register(data, RegisterOptions::default());
        let target = DataTabTarget {
            connection_id: "c1".into(),
            database: "app".into(),
            schema: Some("public".into()),
            catalog: None,
            table_name: "users".into(),
        };
        let hit = s.find_reusable_data_tab(&target, OpenMode::Reuse, DataTabReuseMode::SameTable);
        assert_eq!(hit, Some(("d".to_string(), ExistingMatch::SameTable)));
        assert_eq!(s.find_reusable_data_tab(&target, OpenMode::NewTab, DataTabReuseMode::SameTable), None);
        s.set_pending_changes("d", 2);
        let other = DataTabTarget { table_name: "orders".into(), ..target };
        assert_eq!(s.find_reusable_data_tab(&other, OpenMode::Reuse, DataTabReuseMode::ActiveTab), None);
    }

    #[test]
    fn debug_hides_sql() {
        let mut tab = query("a");
        tab.sql = "select secret".into();
        assert!(!format!("{tab:?}").contains("secret"));
    }
}
