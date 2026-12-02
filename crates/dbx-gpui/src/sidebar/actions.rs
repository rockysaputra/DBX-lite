//! Pure row actions (lib/sidebar/treeNodeClick.ts). P2.3 Task 1 ports the copy helpers
//! (`copyNameForTreeNode`, `copyDisplayPathForTreeNode`, :186-204); Task 6 adds the click policy,
//! arrow navigation, delete shortcut and type-to-search.

use serde_json::Value;

use super::model::{FlatRow, TreeModel, TreeState};
use super::node::{NodeType, TreeNode};
use super::tables;
use crate::connections::js::{self, js_regex, DOT, WS};

/// `tableChildGroupNodeTypes` (treeNodeClick.ts:59).
const TABLE_CHILD_GROUP_TYPES: &[&str] = &[
    "group-columns",
    "group-indexes",
    "group-fkeys",
    "group-triggers",
    "group-constraints",
    "group-partitions",
    "group-table-partitions",
    "group-table-subpartitions",
];

/// `databaseChildGroupNodeTypes` (treeNodeClick.ts:60-74).
const DATABASE_CHILD_GROUP_TYPES: &[&str] = &[
    "group-tables",
    "group-dolt-system-tables",
    "group-views",
    "group-materialized-views",
    "group-procedures",
    "group-functions",
    "group-triggers",
    "group-events",
    "group-sequences",
    "group-synonyms",
    "group-jobs",
    "group-packages",
    "group-types",
];

/// `displayPathObjectNodeTypes` (treeNodeClick.ts:75).
const DISPLAY_PATH_OBJECT_TYPES: &[&str] =
    &["table", "view", "materialized_view", "procedure", "function", "trigger", "event"];

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|v| !v.is_empty())
}

/// `copyNameForTreeNode`: the name Mod+C and "Copy Name" put on the clipboard.
pub fn copy_name(node: &TreeNode) -> String {
    let node_type = node.node_type.as_str();
    if TABLE_CHILD_GROUP_TYPES.contains(&node_type) {
        if let Some(table) = non_empty(node.table_name.as_deref()) {
            return table.to_string();
        }
    }
    if DATABASE_CHILD_GROUP_TYPES.contains(&node_type) {
        return non_empty(node.schema.as_deref())
            .or(non_empty(node.database.as_deref()))
            .unwrap_or(&node.label)
            .to_string();
    }
    if node.node_type == NodeType::Column {
        if let Some(name) = node.meta.as_ref().and_then(|meta| meta.as_object()).and_then(|meta| meta.get("name")) {
            return match name {
                Value::String(name) => name.clone(),
                other => other.to_string(),
            };
        }
        return js_regex!(format!(r"{WS}+\({DOT}+\)$")).replace(&node.label, "").into_owned();
    }
    node.label.clone()
}

/// `copyDisplayPathForTreeNode`: `Conn.db` for a database, `Conn.db.object` for an object row,
/// `None` otherwise.
pub fn copy_display_path(node: &TreeNode, connection_name: &str) -> Option<String> {
    let connection = js::trim(connection_name);
    let database = js::trim(node.database.as_deref().unwrap_or_default());
    if connection.is_empty() || database.is_empty() {
        return None;
    }
    if node.node_type == NodeType::Database {
        return Some(format!("{connection}.{database}"));
    }
    if !DISPLAY_PATH_OBJECT_TYPES.contains(&node.node_type.as_str()) {
        return None;
    }
    let table_name = if node.node_type == NodeType::Table { non_empty(node.table_name.as_deref()) } else { None };
    let object_name = js::trim(non_empty(node.object_name.as_deref()).or(table_name).unwrap_or(&node.label));
    (!object_name.is_empty()).then(|| format!("{connection}.{database}.{object_name}"))
}

// ------------------------------------------------------------------ the click policy

/// `SidebarActivation` (`sidebarActivation`, default `single`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Activation {
    #[default]
    Single,
    Double,
}

impl Activation {
    /// `normalizeEditorSettings`: only `"double"` differs from the default.
    pub fn parse(value: Option<&str>) -> Activation {
        if value == Some("double") {
            Activation::Double
        } else {
            Activation::Single
        }
    }
}

/// `TreeNodeRowAction` (treeNodeClick.ts:7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowAction {
    None,
    Toggle,
    OpenData,
    OpenSource,
    OpenObjectBrowser,
    OpenObjectBrowserAndExpand,
    OpenExtensionDetails,
    OpenSavedSql,
    /// A `mongo-collection` row: its document browser opens (`openMongoTreeData`, RH:1091), never a toggle.
    OpenDocument,
}

impl RowAction {
    /// The Vue string.
    pub fn as_str(self) -> &'static str {
        match self {
            RowAction::None => "none",
            RowAction::Toggle => "toggle",
            RowAction::OpenData => "open-data",
            RowAction::OpenSource => "open-source",
            RowAction::OpenObjectBrowser => "open-object-browser",
            RowAction::OpenObjectBrowserAndExpand => "open-object-browser-and-expand",
            RowAction::OpenExtensionDetails => "open-extension-details",
            RowAction::OpenSavedSql => "open-saved-sql",
            RowAction::OpenDocument => "open-document",
        }
    }
}

/// `TreeNodeRowDoubleClickAction` (treeNodeClick.ts:8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoubleClickAction {
    None,
    Toggle,
    ActivateData,
    OpenData,
    OpenSource,
    OpenDatabaseBrowser,
    OpenObjectBrowser,
    OpenObjectBrowserAndExpand,
    OpenExtensionDetails,
    OpenSavedSql,
    /// A `mongo-collection` row: its document browser opens (`openMongoTreeData`, RH:1091), never a toggle.
    OpenDocument,
}

impl DoubleClickAction {
    /// The Vue string.
    pub fn as_str(self) -> &'static str {
        match self {
            DoubleClickAction::None => "none",
            DoubleClickAction::Toggle => "toggle",
            DoubleClickAction::ActivateData => "activate-data",
            DoubleClickAction::OpenData => "open-data",
            DoubleClickAction::OpenSource => "open-source",
            DoubleClickAction::OpenDatabaseBrowser => "open-database-browser",
            DoubleClickAction::OpenObjectBrowser => "open-object-browser",
            DoubleClickAction::OpenObjectBrowserAndExpand => "open-object-browser-and-expand",
            DoubleClickAction::OpenExtensionDetails => "open-extension-details",
            DoubleClickAction::OpenSavedSql => "open-saved-sql",
            DoubleClickAction::OpenDocument => "open-document",
        }
    }
}

const DATA_TYPES: &[&str] = &["table", "view", "materialized_view"];
/// `toggleLeafNodeTypes` (treeNodeClick.ts:15-37).
const TOGGLE_LEAF_TYPES: &[&str] = &[
    "redis-db",
    "mq-tenant",
    "mqtt-topic",
    "etcd-root",
    "etcd-dashboard",
    "etcd-access-control",
    "nacos-namespace",
    "nacos-access-control",
    "zookeeper-root",
    "consul-root",
    "consul-overview",
    "mongo-gridfs",
    "mongo-collection",
    "mongo-bucket",
    "dynamodb-table",
    "vector-collection",
    "elasticsearch-index",
    "meilisearch-system",
    "user-admin",
    "dameng-users",
    "dameng-roles",
];
/// `directNavigationTreeNodeTypes` (:41).
const DIRECT_NAVIGATION_TYPES: &[&str] = &[
    "consul-root",
    "consul-overview",
    "etcd-root",
    "etcd-dashboard",
    "etcd-access-control",
    "nacos-namespace",
    "nacos-access-control",
    "meilisearch-system",
];
/// `repeatableNavigationTreeNodeTypes` (:42).
const REPEATABLE_NAVIGATION_TYPES: &[&str] =
    &["etcd-root", "etcd-dashboard", "etcd-access-control", "nacos-namespace", "nacos-access-control"];
/// `sourceNodeTypes` (:58).
const SOURCE_TYPES: &[&str] = &[
    "materialized_view",
    "procedure",
    "function",
    "trigger",
    "event",
    "sequence",
    "synonym",
    "job",
    "package",
    "package-body",
    "type",
    "type-body",
];
/// `databaseActivationNodeTypes` (:55).
const DATABASE_ACTIVATION_TYPES: &[&str] = &["database", "schema", "mongo-db"];

/// `isRepeatableNavigationTreeNode`.
pub fn is_repeatable_navigation(t: &NodeType) -> bool {
    REPEATABLE_NAVIGATION_TYPES.contains(&t.as_str())
}

/// `shouldActivateTreeNodeOnSingleClick`.
pub fn activates_on_single_click(t: &str, activation: Activation) -> bool {
    activation != Activation::Double || DIRECT_NAVIGATION_TYPES.contains(&t)
}

/// `shouldBrowseObjectsOnDatabaseActivation`.
fn browses_objects_on_activation(t: &str, enabled: bool) -> bool {
    enabled && DATABASE_ACTIVATION_TYPES.contains(&t)
}

/// `customTypeCapabilities(dbType).details` (databaseObjectCapabilities.ts:193-203).
pub fn custom_type_details(db_type: Option<&str>) -> bool {
    matches!(db_type, Some("postgres" | "opengauss" | "gaussdb" | "kingbase" | "vastbase"))
}

/// `canOpenTreeNodeSource` (treeNodeClick.ts:116-119): `supportsTypeObjectSource` is Xugu only.
pub(crate) fn can_open_source(t: &str, db_type: Option<&str>) -> bool {
    if t == "type" || t == "type-body" {
        return db_type == Some("xugu");
    }
    true
}

/// `treeNodeRowAction` (treeNodeClick.ts:121-137). `db_type` is the connection's effective type.
pub fn row_action(
    t: &NodeType,
    can_expand: bool,
    activation: Activation,
    db_type: Option<&str>,
    browse_on_db: bool,
    can_object_browser: bool,
) -> RowAction {
    let t = t.as_str();
    if !activates_on_single_click(t, activation) {
        return RowAction::None;
    }
    if can_object_browser && browses_objects_on_activation(t, browse_on_db) {
        return if can_expand { RowAction::OpenObjectBrowserAndExpand } else { RowAction::OpenObjectBrowser };
    }
    if t == "extension" {
        return RowAction::OpenExtensionDetails;
    }
    if t == "saved-sql-file" {
        return RowAction::OpenSavedSql;
    }
    if DATA_TYPES.contains(&t) {
        return RowAction::OpenData;
    }
    if t == "mongo-collection" {
        return RowAction::OpenDocument;
    }
    if t == "type" && custom_type_details(db_type) {
        return if can_expand { RowAction::Toggle } else { RowAction::None };
    }
    if (t == "package" || t == "type") && can_expand {
        return RowAction::Toggle;
    }
    if SOURCE_TYPES.contains(&t) && can_open_source(t, db_type) {
        return RowAction::OpenSource;
    }
    if TOGGLE_LEAF_TYPES.contains(&t) || can_expand {
        return RowAction::Toggle;
    }
    RowAction::None
}

/// `shouldRunTreeNodeRowAction` (treeNodeClick.ts:139-144): a second click of a double-click
/// (`click_detail > 1`) is left to the double-click handler.
pub fn should_run_row_action(action: RowAction, click_detail: usize, allow_repeated_toggle: bool) -> bool {
    if action == RowAction::Toggle && allow_repeated_toggle {
        return true;
    }
    action != RowAction::None && click_detail <= 1
}

/// `treeNodeRowDoubleClickAction` (treeNodeClick.ts:146-170).
pub fn double_click_action(
    t: &NodeType,
    can_open_object_browser: bool,
    activation: Activation,
    can_expand: bool,
    db_type: Option<&str>,
    can_open_database_browser: bool,
    browse_on_db: bool,
) -> DoubleClickAction {
    let t = t.as_str();
    if t == "table" {
        return if activation == Activation::Double {
            DoubleClickAction::ActivateData
        } else {
            DoubleClickAction::None
        };
    }
    if t == "connection" && can_open_database_browser && activation != Activation::Double {
        return DoubleClickAction::OpenDatabaseBrowser;
    }
    if activation == Activation::Double {
        if can_open_object_browser && browses_objects_on_activation(t, browse_on_db) {
            return if can_expand {
                DoubleClickAction::OpenObjectBrowserAndExpand
            } else {
                DoubleClickAction::OpenObjectBrowser
            };
        }
        if can_open_object_browser && t == "object-browser" {
            return DoubleClickAction::OpenObjectBrowser;
        }
        if t == "extension" {
            return DoubleClickAction::OpenExtensionDetails;
        }
        if DATA_TYPES.contains(&t) {
            return DoubleClickAction::OpenData;
        }
        if t == "mongo-collection" {
            return DoubleClickAction::OpenDocument;
        }
        if t == "type" && custom_type_details(db_type) {
            return if can_expand { DoubleClickAction::Toggle } else { DoubleClickAction::None };
        }
        if SOURCE_TYPES.contains(&t) && can_open_source(t, db_type) {
            return DoubleClickAction::OpenSource;
        }
        if t == "saved-sql-file" {
            return DoubleClickAction::OpenSavedSql;
        }
        if TOGGLE_LEAF_TYPES.contains(&t) || can_expand {
            return DoubleClickAction::Toggle;
        }
    }
    DoubleClickAction::None
}

/// `dataTabOpenModeFromTreeClick` (dataTabOpenPolicy.ts) for the default `openDataInNewTab`
/// shortcut `Alt` and any other modifier-only value: a table, view or materialized view clicked
/// with exactly that modifier held opens in a new tab.
pub fn opens_data_in_new_tab(t: &NodeType, input: &KeyInput, shortcut: &str, mac: bool) -> bool {
    DATA_TYPES.contains(&t.as_str()) && matches_modifier_only(input, shortcut, mac)
}

// ------------------------------------------------------------------ the object browser gates

/// Whether the driver manifest gives a db type the `objectBrowser` capability: the support level's
/// default (`browse`, `understand` and `operate` have it, `connect` does not), then the entry's own.
pub fn supports_object_browser(db_type: &str) -> bool {
    static TYPES: std::sync::OnceLock<std::collections::HashSet<String>> = std::sync::OnceLock::new();
    TYPES
        .get_or_init(|| {
            let manifest: Value =
                serde_json::from_str(include_str!("../../../dbx-core/assets/database-drivers.manifest.json"))
                    .expect("driver manifest is JSON");
            manifest["drivers"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|entry| {
                    let by_level = matches!(entry["supportLevel"].as_str(), Some("browse" | "understand" | "operate"));
                    entry["capabilities"]["objectBrowser"].as_bool().unwrap_or(by_level)
                })
                .filter_map(|entry| entry["dbType"].as_str().map(str::to_string))
                .collect()
        })
        .contains(db_type)
}

/// `supportsConnectionDatabaseBrowser` (databaseFeatureSupport.ts:229-238).
pub fn supports_connection_database_browser(db_type: &str) -> bool {
    supports_object_browser(db_type) && db_type != "mongodb" && db_type != "mq"
}

/// `supportsObjectBrowserTreeNode` (databaseFeatureSupport.ts:240-246) over the connection's raw
/// `db_type`.
pub fn supports_object_browser_tree_node(db_type: Option<&str>, node_type: &NodeType) -> bool {
    let Some(db_type) = db_type else { return false };
    if !supports_object_browser(db_type) {
        return false;
    }
    if db_type == "mongodb" {
        return node_type.as_str() == "mongo-db";
    }
    let database = node_type.as_str() == "database";
    if database && tables::uses_database_object_tree_type(db_type) {
        return true;
    }
    if database && tables::is_schema_aware(db_type) && db_type != "sqlserver" {
        return false;
    }
    matches!(node_type.as_str(), "database" | "schema" | "object-browser")
}

// ------------------------------------------------------------------ keys

/// A key press as the Vue helpers see it (`KeyboardEvent.key` plus the modifier flags).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyInput {
    pub key: String,
    pub ctrl: bool,
    pub meta: bool,
    pub alt: bool,
    pub shift: bool,
    pub composing: bool,
}

impl KeyInput {
    pub fn new(key: &str) -> KeyInput {
        KeyInput { key: key.to_string(), ..KeyInput::default() }
    }

    /// From a GPUI keystroke. Named keys get their `KeyboardEvent.key` name; a character key is
    /// the typed character (`key_char`) unless Ctrl, Cmd or Alt is held, where it is the key
    /// itself, so `Alt+A` is `a` rather than the composed character.
    pub fn from_keystroke(keystroke: &gpui_kit::Keystroke) -> KeyInput {
        let modifiers = &keystroke.modifiers;
        let combined = modifiers.control || modifiers.platform || modifiers.alt;
        let key = match keystroke.key.as_str() {
            "backspace" => "Backspace".to_string(),
            "delete" => "Delete".to_string(),
            "up" => "ArrowUp".to_string(),
            "down" => "ArrowDown".to_string(),
            "left" => "ArrowLeft".to_string(),
            "right" => "ArrowRight".to_string(),
            "escape" => "Escape".to_string(),
            "enter" => "Enter".to_string(),
            "tab" => "Tab".to_string(),
            "space" => " ".to_string(),
            "home" => "Home".to_string(),
            "end" => "End".to_string(),
            "pageup" => "PageUp".to_string(),
            "pagedown" => "PageDown".to_string(),
            name if name.len() >= 2 && name.starts_with('f') && name[1..].bytes().all(|b| b.is_ascii_digit()) => {
                name.to_uppercase()
            }
            name => match keystroke.key_char.as_deref() {
                Some(typed) if !combined && !typed.is_empty() => typed.to_string(),
                _ => name.to_string(),
            },
        };
        KeyInput {
            key,
            ctrl: modifiers.control,
            meta: modifiers.platform,
            alt: modifiers.alt,
            shift: modifiers.shift,
            composing: false,
        }
    }
}

/// `parseShortcutParts` (shortcutDisplay.ts): `"Mod++"` is Mod and the plus key.
fn shortcut_parts(shortcut: &str) -> Vec<&str> {
    if let Some(prefix) = shortcut.strip_suffix("++") {
        let mut parts: Vec<&str> = prefix.split('+').filter(|part| !part.is_empty()).collect();
        parts.push("Plus");
        return parts;
    }
    shortcut.split('+').filter(|part| !part.is_empty()).collect()
}

fn normalize_key(key: &str) -> String {
    match key {
        " " => "Space".to_string(),
        "+" | "Plus" => "Plus".to_string(),
        key if key.chars().count() == 1 => key.to_lowercase(),
        key => key.to_string(),
    }
}

/// `matchesShortcut` (keyboardShortcuts.ts:142-167), without the `KeyboardEvent.code` fallbacks
/// (a GPUI keystroke already names the physical key).
pub fn matches_shortcut(input: &KeyInput, shortcut: &str, mac: bool) -> bool {
    if input.composing || shortcut.is_empty() {
        return false;
    }
    let parts = shortcut_parts(shortcut);
    let Some((key, modifiers)) = parts.split_last() else { return false };
    let has = |name: &str| modifiers.contains(&name);
    let (uses_mod, uses_meta, uses_ctrl) = (has("Mod"), has("Meta"), has("Ctrl"));
    if uses_mod {
        if mac {
            if !input.meta || input.ctrl != uses_ctrl {
                return false;
            }
        } else {
            if !input.meta && !input.ctrl {
                return false;
            }
            if uses_ctrl && !(input.ctrl && input.meta) {
                return false;
            }
            if uses_meta && !(input.meta && input.ctrl) {
                return false;
            }
        }
    } else if input.meta != uses_meta || input.ctrl != uses_ctrl {
        return false;
    }
    if input.alt != has("Alt") || input.shift != has("Shift") {
        return false;
    }
    normalize_key(&input.key) == normalize_key(key)
}

/// `matchesModifierOnlyShortcut` (keyboardShortcuts.ts:128-140). The press carries no key.
pub fn matches_modifier_only(input: &KeyInput, shortcut: &str, mac: bool) -> bool {
    let _ = mac;
    if input.composing || shortcut.is_empty() {
        return false;
    }
    let (meta, ctrl, alt, shift) = (input.meta, input.ctrl, input.alt, input.shift);
    match shortcut {
        "Mod" => meta != ctrl && !alt && !shift,
        "Meta" => meta && !ctrl && !alt && !shift,
        "Ctrl" => ctrl && !meta && !alt && !shift,
        "Alt" => alt && !meta && !ctrl && !shift,
        "Shift" => shift && !meta && !ctrl && !alt,
        _ => false,
    }
}

/// `isSidebarTreeArrowKey`: an arrow key with no modifier.
pub fn arrow_key(input: &KeyInput) -> Option<ArrowKey> {
    if input.meta || input.ctrl || input.alt || input.shift {
        return None;
    }
    match input.key.as_str() {
        "ArrowUp" => Some(ArrowKey::Up),
        "ArrowDown" => Some(ArrowKey::Down),
        "ArrowLeft" => Some(ArrowKey::Left),
        "ArrowRight" => Some(ArrowKey::Right),
        _ => None,
    }
}

// ------------------------------------------------------------------ arrow navigation

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArrowKey {
    Up,
    Down,
    Left,
    Right,
}

/// `SidebarTreeArrowAction` (sidebarTreeArrowNavigation.ts:6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArrowResult {
    None,
    Select(String),
    Expand(String),
    Collapse(String),
}

/// `isArrowExpandable` (sidebarTreeArrowNavigation.ts:49-57).
fn arrow_expandable(node: &TreeNode, database_type: Option<&str>) -> bool {
    if node.node_type == NodeType::Type {
        if custom_type_details(database_type) {
            return node.extra.get("hasMembers").and_then(Value::as_bool) == Some(true);
        }
        // Other dialects: `canTreeNodeShowExpander` with the Xugu container flag; `hasMembers` plays
        // no part, so an empty type row stays collapsed.
        let explicit = node.extra.get("xuguTypeMembersExpandable").and_then(Value::as_bool) == Some(true);
        return explicit || node.children.as_ref().is_some_and(|children| !children.is_empty());
    }
    super::view::can_show_expander(node)
}

/// `sidebarTreeArrowAction` (sidebarTreeArrowNavigation.ts:16-45): VS Code / file explorer
/// semantics over the visible `rows`. `database_type` is the connection's effective type.
pub fn arrow_target(
    rows: &[FlatRow],
    model: &TreeModel,
    state: &TreeState,
    selected: &str,
    key: ArrowKey,
    database_type: Option<&str>,
) -> ArrowResult {
    let Some(index) = rows.iter().position(|row| row.id == selected) else { return ArrowResult::None };
    let current = &rows[index];
    let Some(node) = model.node(&current.id) else { return ArrowResult::None };
    let expanded = state.expanded.contains(&node.id);
    match key {
        ArrowKey::Up => match index.checked_sub(1) {
            Some(previous) => ArrowResult::Select(rows[previous].id.clone()),
            None => ArrowResult::None,
        },
        ArrowKey::Down => match rows.get(index + 1) {
            Some(next) => ArrowResult::Select(next.id.clone()),
            None => ArrowResult::None,
        },
        ArrowKey::Right => {
            if let Some(next) = rows.get(index + 1).filter(|next| expanded && next.depth == current.depth + 1) {
                return ArrowResult::Select(next.id.clone());
            }
            if !expanded && arrow_expandable(node, database_type) {
                return ArrowResult::Expand(node.id.clone());
            }
            ArrowResult::None
        }
        ArrowKey::Left => {
            if expanded && node.children.as_ref().is_some_and(|children| !children.is_empty()) {
                return ArrowResult::Collapse(node.id.clone());
            }
            match rows[..index].iter().rev().find(|row| row.depth < current.depth) {
                Some(parent) => ArrowResult::Select(parent.id.clone()),
                None => ArrowResult::None,
            }
        }
    }
}

// ------------------------------------------------------------------ type to search, delete

/// `sidebarTypeSearchNextQuery` (sidebarTypeSearch.ts:14-25): the query after a key press, or
/// `None` when the key is not part of a type-to-search.
pub fn type_search_next_query(current: &str, input: &KeyInput) -> Option<String> {
    if input.ctrl || input.meta || input.alt || input.composing {
        return None;
    }
    if input.key == "Backspace" {
        if current.is_empty() {
            return None;
        }
        let mut next = current.to_string();
        next.pop();
        return Some(next);
    }
    // `event.key.length !== 1` counts UTF-16 units.
    if input.key.encode_utf16().count() != 1 {
        return None;
    }
    if input.key == " " && js::trim(current).is_empty() {
        return None;
    }
    Some(format!("{current}{}", input.key))
}

/// `handleSidebarTreeDeleteShortcut` (sidebarTreeDeleteShortcut.ts:17-35). The caller supplies the
/// two requests; the return value is `handled` (the event is then prevented and stopped).
/// - `active_hbase_table`: the active node is a table of an HBase connection.
/// - `multi_selection_has_active`: more than one node is selected and the active one is among them.
pub fn handle_delete_shortcut(
    input: &KeyInput,
    active_hbase_table: bool,
    multi_selection_has_active: bool,
    request_hbase_table_delete: impl FnOnce() -> bool,
    request_default_delete: impl FnOnce() -> bool,
) -> bool {
    let unmodified = !input.meta && !input.ctrl && !input.alt && !input.shift;
    if !unmodified || !(input.key == "Delete" || input.key == "Backspace") {
        return false;
    }
    if active_hbase_table && multi_selection_has_active {
        return true;
    }
    if active_hbase_table {
        request_hbase_table_delete()
    } else {
        request_default_delete()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shortcut_matching_follows_vue() {
        let key =
            |key: &str, ctrl, meta, alt, shift| KeyInput { key: key.into(), ctrl, meta, alt, shift, composing: false };
        // Mod+C is Cmd+C on macOS, Ctrl+C elsewhere.
        assert!(matches_shortcut(&key("c", false, true, false, false), "Mod+C", true));
        assert!(!matches_shortcut(&key("c", true, false, false, false), "Mod+C", true));
        assert!(matches_shortcut(&key("c", true, false, false, false), "Mod+C", false));
        assert!(!matches_shortcut(&key("c", true, false, false, true), "Mod+C", false));
        assert!(matches_shortcut(&key("e", false, true, false, false), "Mod+E", true));
        // Shift+Mod+D.
        assert!(matches_shortcut(&key("d", false, true, false, true), "Shift+Mod+D", true));
        assert!(!matches_shortcut(&key("d", false, true, false, false), "Shift+Mod+D", true));
        // An unbound action never matches.
        assert!(!matches_shortcut(&key("c", false, true, false, false), "", true));
        // Modifier-only.
        assert!(matches_modifier_only(&key("", false, false, true, false), "Alt", true));
        assert!(!matches_modifier_only(&key("", false, true, true, false), "Alt", true));
    }

    #[test]
    fn arrow_keys_need_no_modifier() {
        let mut input = KeyInput::new("ArrowDown");
        assert_eq!(arrow_key(&input), Some(ArrowKey::Down));
        input.shift = true;
        assert_eq!(arrow_key(&input), None);
        assert_eq!(arrow_key(&KeyInput::new("Enter")), None);
    }

    #[test]
    fn the_object_browser_gates_follow_the_manifest() {
        assert!(supports_object_browser("mysql"));
        assert!(supports_object_browser("sqlite"));
        assert!(!supports_object_browser("redis"));
        assert!(supports_connection_database_browser("postgres"));
        assert!(!supports_connection_database_browser("mongodb"));
        assert!(supports_object_browser_tree_node(Some("mongodb"), &NodeType::Other("mongo-db".into())));
        assert!(supports_object_browser_tree_node(Some("mysql"), &NodeType::Database));
        // PostgreSQL browses schemas, not databases.
        assert!(!supports_object_browser_tree_node(Some("postgres"), &NodeType::Database));
        assert!(supports_object_browser_tree_node(Some("postgres"), &NodeType::Schema));
        assert!(!supports_object_browser_tree_node(None, &NodeType::Database));
    }

    #[test]
    fn a_data_click_with_the_modifier_opens_a_new_tab() {
        let alt = KeyInput { alt: true, ..KeyInput::default() };
        assert!(opens_data_in_new_tab(&NodeType::Table, &alt, "Alt", true));
        assert!(!opens_data_in_new_tab(&NodeType::Database, &alt, "Alt", true));
        assert!(!opens_data_in_new_tab(&NodeType::Table, &KeyInput::default(), "Alt", true));
    }

    #[test]
    fn type_search_edits_the_query() {
        assert_eq!(type_search_next_query("ab", &KeyInput::new("Backspace")).as_deref(), Some("a"));
        assert_eq!(type_search_next_query("", &KeyInput::new("Backspace")), None);
        assert_eq!(type_search_next_query("a", &KeyInput::new("b")).as_deref(), Some("ab"));
        assert_eq!(type_search_next_query("", &KeyInput::new(" ")), None);
        assert_eq!(type_search_next_query("a", &KeyInput::new(" ")).as_deref(), Some("a "));
        assert_eq!(type_search_next_query("a", &KeyInput::new("Enter")), None);
    }

    #[test]
    fn column_name_drops_the_type_suffix() {
        let column = |label: &str| copy_name(&TreeNode::new("c", label, NodeType::Column));
        assert_eq!(column("id (INTEGER)"), "id");
        assert_eq!(column("created at (timestamp with time zone)"), "created at");
        assert_eq!(column("plain"), "plain");
        let with_meta =
            TreeNode { meta: Some(json!({ "name": "real" })), ..TreeNode::new("c", "x (INT)", NodeType::Column) };
        assert_eq!(copy_name(&with_meta), "real");
    }

    fn collection() -> NodeType {
        NodeType::Other("mongo-collection".into())
    }

    #[test]
    fn row_action_for_mongo_collection_is_open_document() {
        for can_expand in [false, true] {
            let action = row_action(&collection(), can_expand, Activation::Single, Some("mongodb"), false, false);
            assert_eq!(action, RowAction::OpenDocument);
        }
        // Double activation: a single click only selects.
        let action = row_action(&collection(), false, Activation::Double, Some("mongodb"), false, false);
        assert_eq!(action, RowAction::None);
        // Other document-like leaves keep their toggle.
        let other = NodeType::Other("dynamodb-table".into());
        assert_eq!(row_action(&other, false, Activation::Single, None, false, false), RowAction::Toggle);
    }

    #[test]
    fn double_click_for_mongo_collection_is_open_document() {
        let action =
            double_click_action(&collection(), false, Activation::Double, false, Some("mongodb"), false, false);
        assert_eq!(action, DoubleClickAction::OpenDocument);
        // Single activation: the first click opened it, the double click adds nothing.
        let action =
            double_click_action(&collection(), false, Activation::Single, false, Some("mongodb"), false, false);
        assert_eq!(action, DoubleClickAction::None);
        assert_eq!(RowAction::OpenDocument.as_str(), "open-document");
        assert_eq!(DoubleClickAction::OpenDocument.as_str(), "open-document");
    }
}
