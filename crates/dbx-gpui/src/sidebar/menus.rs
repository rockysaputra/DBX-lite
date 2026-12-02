//! The sidebar context menus as data: `treeItemMenuItems` (`SidebarTreeRuntimeHost.vue:6406-6455`)
//! and the five factories it runs, in order:
//!
//! | factory | Vue |
//! |---|---|
//! | connection and connection group | `buildConnectionSidebarMenu` RH:5402-5608 |
//! | database and schema | `buildDatabaseSidebarMenu` RH:5610-5757 |
//! | special nodes (Queries, key-value, document, search, extensions) | `buildSpecialSidebarMenu` RH:5758-5983 |
//! | objects (table, view, column, index, routine …) | `buildObjectSidebarMenu` RH:5985-6330 |
//! | object folders | `buildObjectGroupSidebarMenu` RH:6331-6402 |
//!
//! [`menu_for`] returns [`MenuEntry`]s with i18n keys; the view turns them into
//! `widgets::context_menu::MenuItem`s. Every entry shows exactly when the Vue predicate holds. The
//! predicates that depend on the database type come from `tables_generated::MENU_CAPS`, which
//! `scripts/gpui/sidebar-menu-caps.mjs` evaluates with the real Vue modules; the ones that read the
//! saved connection or the tree state are ported by hand next to the entry that uses them.
//!
//! Entries whose target is built by a later plan keep the label, icon and order Vue gives them and
//! carry [`MenuAction::Unbuilt`]. They are drawn disabled ([`MenuEntry::is_enabled`], ruling F3: an
//! enabled no-op confuses users) until the owning plan lands; `MenuEntry::enabled` keeps Vue's own
//! state, which the menu-shape tests compare. A parity-gaps row per entry names the plan.

use dbx_core::models::connection::{ConnectionConfig, TransportLayerConfig};

use super::actions::{
    copy_display_path, custom_type_details, supports_connection_database_browser, supports_object_browser_tree_node,
};
use super::copy_connection_info::{connection_url_copy_formats, UrlCopyFormat};
use super::export_targets::{table_data_export_targets, ExportDataFormat};
use super::layout::SidebarLayout;
use super::model::TreeState;
use super::node::{NodeType, TreeNode};
use super::tables::{self, menu_cap};
use super::view::{connection_action_targets, is_group_label};
use crate::connections::rules;
use crate::icons::IconName;
use crate::objects::clipboard::TableClipboardMenuState;
use crate::objects::sidebar::ObjectAction;

/// SHA-256 of the five Vue factories this file is ported from (`sfcSourceHashes` in
/// `tests/fixtures/sidebar-parity.json`). `tests/sidebar_parity.rs` compares them with the fixture:
/// when a factory changes upstream the test fails until this file is reviewed against it and the
/// hashes below are updated.
pub const VUE_FACTORY_HASHES: [(&str, &str); 5] = [
    ("buildConnectionSidebarMenu", "6a7b3b82439b977ecac3e08c726a76c74790d90d6bb084f33b2da0f508b957f7"),
    ("buildDatabaseSidebarMenu", "96c5f1e0360008fad3250115eafacf6e792cacb63ac54bbcf413e70c521b2c95"),
    ("buildSpecialSidebarMenu", "85219d201e6bf8bb9b25f083489d3571f14c69d48d843aa0dfa450c0add86eca"),
    ("buildObjectSidebarMenu", "fb22d59919b21aedfd6e138385917772b12638aa06ba484f75cca4f598f1a52a"),
    ("buildObjectGroupSidebarMenu", "d280c912bfa4b68ae1856adec5a09d732d5ab8cd89a0526054f0f9a91d305f80"),
];

/// What a menu entry does. `Unbuilt(plan:what)` is an entry drawn for parity whose target a later
/// plan builds; `None` is a separator.
#[derive(Clone, Debug, PartialEq)]
pub enum MenuAction {
    None,
    // connection
    OpenConnection,
    CancelConnecting,
    Disconnect,
    DisconnectAndForget,
    CopyName,
    CopyDisplayPath,
    /// `copySelectedNames` ("Copy Table"): the selected names on the clipboard.
    CopySelection,
    Refresh,
    EditConnection,
    DuplicateConnection,
    DeleteConnection,
    MoveToGroup(Option<String>),
    MoveToNewGroup,
    // connection group
    NewConnectionInGroup,
    NewSubgroup,
    DisconnectGroup,
    RenameGroup,
    DeleteGroup,
    // database, schema, objects
    TogglePin,
    CloseDatabaseConnection,
    SetDefaultDatabase,
    ClearDefaultDatabase,
    SetDefaultSchema,
    ClearDefaultSchema,
    // folders
    ExpandAll,
    // queries (P2.4)
    /// "New Query" on any node that offers it (`newQuery`, RH:1809).
    NewQuery,
    /// "Generate SQL" > SELECT / INSERT / UPDATE / DELETE (`newSelectTemplate` and its siblings, RH:1992-2083).
    GenerateSql(GenerateSql),
    // table data (P2.6)
    /// "View Data" (`openDataImmediately`, RH:1801).
    ViewData,
    /// "View in New Tab" (`openDataInNewTabImmediately`, RH:1805).
    ViewDataInNewTab,
    // saved SQL (P2.7 Task 9, the Queries node)
    /// "Open SQL" on a Queries file (`openSavedSqlFile`).
    SavedSqlOpen,
    /// "Copy SQL" (`copySavedSqlFiles`).
    SavedSqlCopy,
    /// "Paste SQL" (`requestPasteTreeClipboard`, the saved-SQL branch).
    SavedSqlPaste,
    /// "Rename SQL": the inline rename.
    SavedSqlRename,
    /// "Delete SQL": the confirm, then `deleteFile`.
    SavedSqlDelete,
    /// "Export SQL" (`exportSavedSqlFile`, RH:1584-1595): `SidebarEvent::ExportSavedSql` (P3.8).
    SavedSqlExport,
    // P2.8 Task 10b
    /// "Copy Connection Info" > a format (`copyConnectionUrlFormat`, RH:2257): the password formats ask first.
    CopyConnectionInfo {
        format: UrlCopyFormat,
        database: Option<String>,
    },
    /// "Reveal in File Manager" (`revealDatabaseFile`, SQLite / DuckDB / Access files).
    RevealDatabaseFile,
    /// "Schema Filter" (`openVisibleSchemasDialog`): the Visible Schemas dialog.
    VisibleSchemas,
    /// "Configure Visible Objects" (`openSidebarVisibleDatabases`): the visible-databases dialog.
    VisibleObjects,
    /// "Table Name Filters" (`openSidebarTableNameFilters`): the Filters dialog of an object folder.
    TableNameFilters,
    /// "Copy Final Proxy Port" (`copyFinalProxyPort`): a connection with an enabled transport layer.
    CopyFinalProxyPort,
    /// A table, object, database or schema action the workspace runs (P3.2, ruling R2):
    /// `SidebarEvent::ObjectAction`.
    Object(ObjectAction),
    /// "Execute SQL File" (`openSqlFileExecution`, STR:60-66): `SidebarEvent::RunSqlFile` (P3.8).
    RunSqlFile,
    /// "Export Database" (`openDatabaseExport`, STR:108-121): `SidebarEvent::ExportDatabase` (P3.8 Task 7).
    ExportDatabase,
    /// "Export All Databases" (`openAllDatabasesExport`, STR:123-125): `SidebarEvent::ExportDatabase`.
    ExportAllDatabases,
    /// "Export Data" > a format (`exportData` / `exportDataXlsx`, STE:518-580):
    /// `SidebarEvent::ExportTableData`.
    ExportData(ExportDataFormat),
    /// "Import Data" (`openTableImport`, STR:130-139): `SidebarEvent::OpenTableImport` (P3.9 Task 4).
    OpenTableImport,
    /// "Data Transfer" on a database, schema or mongo-db row (`openTransfer`, STR:21-28):
    /// `SidebarEvent::OpenDataTransfer` (P3.9 Task 8).
    OpenDataTransfer,
    /// Paste Table over a cross-context table copy (`openTransferFromTreeClipboard`, RH:1266-1283):
    /// `SidebarEvent::OpenDataTransfer` with the copied tables (P3.9 Task 8).
    TransferTreeClipboard,
    /// "View Diagram" (`openDiagram`, `useSidebarTreeToolRuntime.ts:68-84`): `SidebarEvent::OpenDiagram` (P4.5 Task 5).
    OpenDiagram,
    /// "Field Lineage" (`openFieldLineage`, `useSidebarTreeToolRuntime.ts:171-184`): `SidebarEvent::OpenFieldLineage`
    /// (P4.5 Task 5).
    OpenFieldLineage,
    /// "Set Database Alias", "Clear current DB" (a `redis-db` row) and "Instance Info" (a Redis
    /// connection): `SidebarEvent::RedisMenu` (P5.2 Task 3).
    Redis(RedisMenuAction),
    /// "View Data" on a `mongo-collection` row: `SidebarEvent::OpenDocument` (P5.5 Task 2).
    Document(DocumentMenuAction),
    /// Drawn like Vue, wired by a later plan (the tag names the owning plan).
    Unbuilt(&'static str),
}

/// What a MongoDB row's menu entry asks the workspace for (`SidebarEvent::OpenDocument`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocumentMenuAction {
    /// `contextMenu.viewData` (`RH:5918`): the collection's document browser tab.
    ViewData,
}

/// What a Redis row's menu entry asks the workspace for (`SidebarEvent::RedisMenu`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RedisMenuAction {
    /// `prepareRedisDatabaseAliasDialog` (`DM:954-960`).
    SetAlias,
    /// `showFlushRedisDbConfirm` (`RH:5049-5055`).
    FlushDb,
    /// `openRedisInstanceInfo` (`RH:1850-1855`).
    InstanceInfo,
}

/// The Generate SQL submenu entries. DDL loads the object's DDL and formats it with the formatter
/// engine (P2.8, ruling R1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GenerateSql {
    Select,
    Insert,
    Update,
    Delete,
    Ddl,
}

/// A label: an i18n key, a key with named arguments, or text that is not translated (a group name).
#[derive(Clone, Debug, PartialEq)]
pub enum MenuLabel {
    Key(&'static str),
    KeyArgs(&'static str, Vec<(&'static str, String)>),
    Literal(String),
}

impl MenuLabel {
    /// The key (or the literal text), for tests and logs.
    pub fn text_key(&self) -> &str {
        match self {
            MenuLabel::Key(key) | MenuLabel::KeyArgs(key, _) => key,
            MenuLabel::Literal(text) => text,
        }
    }
}

/// P2.4 builds New Query and Generate SQL (SELECT, INSERT, UPDATE, DELETE): their `MenuAction`s have
/// a target in `view/menu_actions.rs`. Generate SQL > DDL (`p2.8:`) and the saved SQL entries
/// (`p2.7:`) keep a later tag and stay disabled.
pub const P2_4_ENTRIES_BUILT: bool = true;

/// Whether an entry whose target is built by a later plan can be used yet.
fn unbuilt_target_exists(tag: &str) -> bool {
    tag.starts_with("p2.4:") && P2_4_ENTRIES_BUILT
}

/// One entry of a menu (`ContextMenuItem`).
#[derive(Clone, Debug, PartialEq)]
pub struct MenuEntry {
    pub key: MenuLabel,
    pub icon: Option<IconName>,
    pub shortcut: Option<String>,
    pub action: MenuAction,
    /// Vue's own enabled state for the entry (the empty history child, a pasted file without a
    /// clipboard, ...). What the menu draws and accepts is [`MenuEntry::is_enabled`].
    pub enabled: bool,
    pub destructive: bool,
    pub children: Vec<MenuEntry>,
    pub separator: bool,
    /// `indentLevel` of a submenu row (the Move to Group destinations).
    pub indent: usize,
    /// The row's `title` (a group's path).
    pub title: Option<String>,
}

impl MenuEntry {
    fn new(key: &'static str, icon: IconName, action: MenuAction) -> MenuEntry {
        MenuEntry {
            key: MenuLabel::Key(key),
            icon: Some(icon),
            shortcut: None,
            action,
            enabled: true,
            destructive: false,
            children: Vec::new(),
            separator: false,
            indent: 0,
            title: None,
        }
    }

    /// An entry whose target a later plan builds (`plan` is `"p4:docs"`).
    fn later(key: &'static str, icon: IconName, plan: &'static str) -> MenuEntry {
        MenuEntry::new(key, icon, MenuAction::Unbuilt(plan))
    }

    fn args(key: &'static str, args: Vec<(&'static str, String)>, icon: IconName, action: MenuAction) -> MenuEntry {
        MenuEntry { key: MenuLabel::KeyArgs(key, args), ..MenuEntry::new(key, icon, action) }
    }

    /// Whether the entry can be clicked: Vue enables it and, for a later-plan entry, its target exists.
    pub fn is_enabled(&self) -> bool {
        self.enabled
            && match &self.action {
                MenuAction::Unbuilt(tag) => unbuilt_target_exists(tag),
                MenuAction::Object(action) => action.is_built(),
                _ => true,
            }
    }

    fn sep() -> MenuEntry {
        MenuEntry {
            key: MenuLabel::Key(""),
            icon: None,
            shortcut: None,
            action: MenuAction::None,
            enabled: true,
            destructive: false,
            children: Vec::new(),
            separator: true,
            indent: 0,
            title: None,
        }
    }

    /// A text row without an icon (`CSV`, `SELECT`).
    fn plain(label: &'static str, action: MenuAction) -> MenuEntry {
        MenuEntry {
            key: MenuLabel::Literal(label.to_string()),
            icon: None,
            ..MenuEntry::new("", IconName::Check, action)
        }
    }

    fn shortcut(mut self, shortcut: &str) -> MenuEntry {
        self.shortcut = Some(shortcut.to_string());
        self
    }

    fn destructive(mut self) -> MenuEntry {
        self.destructive = true;
        self
    }

    fn disabled_if(mut self, disabled: bool) -> MenuEntry {
        self.enabled = !disabled;
        self
    }

    fn with_children(mut self, children: Vec<MenuEntry>) -> MenuEntry {
        self.children = children;
        self
    }

    fn with_label(mut self, label: MenuLabel) -> MenuEntry {
        self.key = label;
        self
    }
}

/// The shortcut texts the entries show (`settingsStore.editorSettings.shortcuts`).
#[derive(Clone, Debug, PartialEq)]
pub struct ShortcutLabels {
    pub copy_selection: String,
    pub paste_selection: String,
    pub edit_connection: String,
    pub open_data_in_new_tab: String,
}

impl Default for ShortcutLabels {
    /// The registry defaults (`shortcutRegistry.ts:570-593`).
    fn default() -> Self {
        ShortcutLabels {
            copy_selection: "Mod+C".into(),
            paste_selection: "Mod+V".into(),
            edit_connection: "Mod+E".into(),
            open_data_in_new_tab: "Alt".into(),
        }
    }
}

const SHORTCUT_RENAME: &str = "F2";
const SHORTCUT_REFRESH: &str = "F5";
const SHORTCUT_DELETE: &str = "Delete";

/// What a menu is built from (`createSidebarMenuContext` and the Vue refs the factories read).
pub struct MenuContext<'a> {
    pub node: &'a TreeNode,
    pub config: Option<&'a ConnectionConfig>,
    pub state: &'a TreeState,
    pub layout: &'a SidebarLayout,
    /// The selected rows in visible order (`selectedTreeNodesInVisibleOrder`).
    pub selection: &'a [TreeNode],
    pub pinned: bool,
    pub shortcuts: &'a ShortcutLabels,
    /// `connectionStore.treeClipboard.kind === "saved-sql-copy"` (with files): the Paste SQL entries.
    pub clipboard: bool,
    /// The table clipboard against `node` (P3.2 Task 5); the view computes it.
    pub table_paste: TablePasteMenu,
}

/// What the table clipboard offers on a row (`treeTableClipboardMenuItems`, RH:6312-6329, and the
/// folder's Paste Table, RH:6345-6347).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TablePasteMenu {
    /// `tableClipboardMenuState` for a table row with a connection and a database; `None` shows Copy only.
    pub state: Option<TableClipboardMenuState>,
    /// `canPasteTreeClipboardToCurrentNode()`: the copied tables come from this row's context.
    pub can_paste: bool,
    /// `canTransferTreeClipboardToCurrentNode()`: a cross-context paste (a transfer, P3.9).
    pub can_transfer: bool,
}

struct Env<'a> {
    ctx: &'a MenuContext<'a>,
    node: &'a TreeNode,
    config: Option<&'a ConnectionConfig>,
    /// `currentDatabaseType()`.
    eff: Option<&'a str>,
    /// `rawDatabaseType()`.
    raw: Option<&'a str>,
}

impl<'a> Env<'a> {
    fn new(ctx: &'a MenuContext<'a>) -> Env<'a> {
        let config = ctx.config;
        Env {
            ctx,
            node: ctx.node,
            config,
            eff: config.map(rules::effective_database_type),
            raw: config.map(|config| config.db_type.as_str()),
        }
    }

    fn kind(&self) -> &str {
        self.node.node_type.as_str()
    }

    fn eff_cap(&self, flag: &str) -> bool {
        self.eff.is_some_and(|db_type| menu_cap(flag, db_type))
    }

    fn raw_cap(&self, flag: &str) -> bool {
        self.raw.is_some_and(|db_type| menu_cap(flag, db_type))
    }

    fn read_only(&self) -> bool {
        self.config.is_some_and(|config| config.read_only)
    }

    fn has_database(&self) -> bool {
        self.node.database.is_some()
    }

    fn linked(&self) -> bool {
        is_sql_server_linked(self.node)
    }

    fn connected(&self) -> bool {
        self.node.connection_id.as_deref().is_some_and(|id| self.ctx.state.connected.contains(id))
    }

    fn connecting(&self) -> bool {
        self.kind() == "connection"
            && self.node.connection_id.as_deref().is_some_and(|id| self.ctx.state.connecting.contains(id))
    }

    fn selected_refs(&self) -> Vec<&'a TreeNode> {
        self.ctx.selection.iter().collect()
    }

    fn connection_targets(&self) -> Vec<&'a TreeNode> {
        connection_action_targets(self.node, &self.selected_refs())
    }

    /// `isXuguSyntheticTreeNode(currentDatabaseType(), node.type, node.schema)`.
    fn xugu_synthetic(&self) -> bool {
        self.eff == Some("xugu")
            && self.kind() == "schema"
            && matches!(
                self.node.schema.as_deref(),
                Some("\u{0}DBX_XUGU_PUBLIC_SYNONYMS" | "\u{0}DBX_XUGU_SCHEDULER_JOBS")
            )
    }

    /// `canCreateTable` (RH:3458-3466).
    fn can_create_table(&self) -> bool {
        let hbase_creation = self.raw == Some("hbase") && !self.read_only();
        matches!(self.kind(), "database" | "schema" | "group-tables")
            && !self.linked()
            && self.has_database()
            && (hbase_creation || self.raw_cap("raw.tableStructureEdit"))
    }

    /// `canOpenTableImport` (RH:4587-4592).
    fn can_import(&self) -> bool {
        let supported = self.kind() == "table"
            || (matches!(self.kind(), "database" | "schema" | "group-tables") && self.can_create_table());
        supported
            && !self.linked()
            && self.node.connection_id.is_some()
            && self.has_database()
            && self.eff_cap("eff.tableImport")
    }

    /// `canOpenStructureEditor` (RH:4593-4597).
    fn can_edit_structure(&self) -> bool {
        let editable =
            self.kind() == "table" || (matches!(self.kind(), "column" | "index") && self.node.table_name.is_some());
        editable
            && !self.linked()
            && self.node.connection_id.is_some()
            && self.has_database()
            && self.raw_cap("raw.tableStructureEdit")
    }

    fn is_table_not_view(&self) -> bool {
        self.kind() == "table" && !self.linked()
    }

    fn is_pkg_member(&self) -> bool {
        self.node.extra.get("parentType").and_then(|v| v.as_str()) == Some("package")
            && self.node.extra.get("parentName").and_then(|v| v.as_str()).is_some_and(|name| !name.is_empty())
    }

    fn has_type_menu(&self) -> bool {
        matches!(
            self.kind(),
            "connection"
                | "database"
                | "schema"
                | "table"
                | "view"
                | "column"
                | "procedure"
                | "function"
                | "trigger"
                | "package"
                | "package-body"
                | "type"
                | "type-body"
        ) || is_group_label(&self.node.node_type)
    }

    /// `canDropTableChildObject` (RH:2423-2459) for the active node.
    fn can_drop_child(&self) -> bool {
        can_drop_table_child(self.node, self.eff)
    }

    /// `mongodb`, not read only (`supportsMongoAllDriverMutations`).
    fn mongo_mutations(&self) -> bool {
        self.config.is_some_and(|config| config.db_type.as_str() == "mongodb" && !config.read_only)
    }

    fn mongo_native(&self) -> bool {
        self.mongo_mutations()
            && !matches!(
                self.config
                    .and_then(|config| config.driver_profile.as_deref())
                    .map(|p| p.trim().to_lowercase())
                    .as_deref(),
                Some("mongodb-legacy" | "mongodb_legacy" | "legacy")
            )
    }

    fn collection_kind(&self) -> &str {
        self.node
            .meta
            .as_ref()
            .and_then(|meta| meta.get("collectionKind"))
            .and_then(|kind| kind.as_str())
            .filter(|kind| !kind.is_empty())
            .unwrap_or("collection")
    }

    /// `canMutateMongoIndexes` for `collectionKind`: only plain collections hold manageable indexes
    /// (`mongoCollectionSupportsIndexes`).
    fn mongo_index_mutations(&self) -> bool {
        self.node.connection_id.is_some()
            && self.mongo_mutations()
            && matches!(self.collection_kind(), "collection" | "timeseries")
    }

    /// `mongoIndexCollectionName` for a `group-indexes` node.
    fn can_manage_mongo_indexes_group(&self) -> bool {
        self.kind() == "group-indexes"
            && self.node.table_name.as_deref().is_some_and(|name| !name.is_empty())
            && self.has_database()
            && self.mongo_index_mutations()
    }

    fn is_default_database(&self) -> bool {
        let (Some(config), Some(database)) = (self.config, self.node.database.as_deref()) else { return false };
        if !matches!(self.kind(), "database" | "redis-db" | "mongo-db" | "vector-database") || database.is_empty() {
            return false;
        }
        if config.db_type.as_str() == "cloudflare-d1" {
            return database == "main";
        }
        config.database.as_deref() == Some(database)
    }

    fn is_default_schema(&self) -> bool {
        let (Some(config), Some(schema)) = (self.config, self.node.schema.as_deref()) else { return false };
        self.kind() == "schema" && !schema.is_empty() && config.default_schema.as_deref() == Some(schema)
    }

    /// `selectedSidebarBatchTargets(activeNode, selection, canDropTreeNode)` (sidebarTreeSelection.ts).
    fn batch_drop_targets(&self) -> Vec<&'a TreeNode> {
        let selection = &self.ctx.selection;
        if selection.len() <= 1 || !selection.iter().any(|node| node.id == self.node.id) {
            return Vec::new();
        }
        let first = &selection[0];
        if first.connection_id.is_none()
            || first.database.as_deref().is_none_or(str::is_empty)
            || !selection.iter().all(|node| node.node_type == first.node_type)
        {
            return Vec::new();
        }
        let usable = selection.iter().all(|node| {
            node.connection_id == first.connection_id
                && node.database == first.database
                && self.can_drop_tree_node(node)
        });
        if usable {
            selection.iter().collect()
        } else {
            Vec::new()
        }
    }

    /// `canDropTreeNode` (RH:2765-2776).
    fn can_drop_tree_node(&self, node: &TreeNode) -> bool {
        if is_sql_server_linked(node) {
            return false;
        }
        match node.node_type.as_str() {
            "table" => node.connection_id.is_some() && node.database.is_some(),
            "view" | "materialized_view" | "procedure" | "function" | "event" => {
                node.connection_id.is_some() && node.database.is_some()
            }
            _ => self.can_drop_mongo_index(node) || can_drop_table_child(node, self.eff),
        }
    }

    /// `canDropMongoIndexNode`.
    fn can_drop_mongo_index(&self, node: &TreeNode) -> bool {
        if node.node_type != NodeType::Index
            || node.connection_id.is_none()
            || node.database.is_none()
            || node.table_name.is_none()
        {
            return false;
        }
        let primary =
            node.meta.as_ref().and_then(|meta| meta.get("is_primary")).and_then(|v| v.as_bool()).unwrap_or(false);
        let name = node.meta.as_ref().and_then(|meta| meta.get("name")).and_then(|v| v.as_str()).unwrap_or(&node.label);
        self.mongo_mutations() && !primary && name != "_id_"
    }

    fn batch_table_targets(&self) -> Vec<&'a TreeNode> {
        let targets = self.batch_drop_targets();
        if targets.len() > 1 && targets.iter().all(|node| node.node_type == NodeType::Table) {
            targets
        } else {
            Vec::new()
        }
    }

    fn batch_truncate_count(&self) -> usize {
        let targets = self.batch_table_targets();
        if targets.iter().all(|_| self.eff_cap("eff.truncate")) {
            targets.len()
        } else {
            0
        }
    }

    fn batch_auto_increment_count(&self) -> usize {
        let targets = self.batch_table_targets();
        if self.raw_cap("raw.mysqlAutoIncrement") && mysql_profile_is_native(self.config) {
            targets.len()
        } else {
            0
        }
    }

    /// `deleteMenuLabel` (RH:6409-6420).
    fn drop_label(&self, key: &'static str) -> MenuLabel {
        let targets = self.batch_drop_targets();
        if targets.len() > 1 {
            let batch = if targets.iter().all(|node| node.node_type == NodeType::Index) {
                "contextMenu.batchDropIndexes"
            } else {
                "contextMenu.batchDrop"
            };
            return MenuLabel::KeyArgs(batch, vec![("count", targets.len().to_string())]);
        }
        MenuLabel::Key(key)
    }

    /// `deleteMenuAction` (RH:6414): the batch drop when several rows form a batch, else `single`.
    fn drop_action(&self, single: ObjectAction) -> MenuAction {
        MenuAction::Object(if self.batch_drop_targets().len() > 1 { ObjectAction::BatchDrop } else { single })
    }

    /// `truncateMenuAction` (RH:6416).
    fn truncate_action(&self, single: ObjectAction) -> MenuAction {
        MenuAction::Object(if self.batch_truncate_count() > 1 { ObjectAction::BatchTruncate } else { single })
    }

    /// `emptyMenuAction` (RH:6418).
    fn empty_action(&self, single: ObjectAction) -> MenuAction {
        MenuAction::Object(if self.batch_table_targets().len() > 1 { ObjectAction::BatchEmpty } else { single })
    }

    /// `selectedDataExportTargetCount` (`RH:5278`, R11): the data export targets of the clicked row
    /// among the selected rows (the active execution context, tables only).
    fn data_export_count(&self) -> usize {
        table_data_export_targets(self.node, &self.ctx.selection).len()
    }

    /// The tables "Add to AI" acts on: the selected tables of the same database
    /// when the clicked row is among several, else the clicked row.
    fn table_targets_count(&self) -> usize {
        let selection = &self.ctx.selection;
        if self.kind() != "table" || selection.len() <= 1 || !selection.iter().any(|node| node.id == self.node.id) {
            return 1;
        }
        let tables: Vec<&TreeNode> = selection.iter().filter(|node| node.node_type == NodeType::Table).collect();
        let same_scope = tables
            .iter()
            .all(|node| node.connection_id == self.node.connection_id && node.database == self.node.database);
        if tables.len() > 1 && same_scope {
            tables.len()
        } else {
            1
        }
    }
}

fn mysql_profile_is_native(config: Option<&ConnectionConfig>) -> bool {
    config.is_some_and(|config| {
        config.db_type.as_str() == "mysql"
            && config
                .driver_profile
                .as_deref()
                .map(|p| p.trim().to_lowercase())
                .is_none_or(|p| p.is_empty() || p == "mysql")
    })
}

/// `isSqlServerLinkedNode`.
fn is_sql_server_linked(node: &TreeNode) -> bool {
    let non_empty = |value: &Option<String>| value.as_deref().is_some_and(|v| !v.is_empty());
    if non_empty(&node.linked_server) || non_empty(&node.linked_catalog) || non_empty(&node.linked_schema) {
        return true;
    }
    let Some(rest) = node.schema.as_deref().and_then(|schema| schema.strip_prefix("__dbx_sqlserver_linked__:")) else {
        return false;
    };
    let parts: Vec<&str> = rest.split('|').collect();
    parts.len() == 3 && parts.iter().all(|part| !part.trim().is_empty())
}

/// `tableChildDropObjectName` (RH:2397-2403): `meta.name`, else the label (minus a ` (…)` suffix,
/// except for a foreign key). Not trimmed.
pub(crate) fn table_child_name(node: &TreeNode) -> String {
    match node.meta.as_ref().and_then(|meta| meta.get("name")).and_then(|name| name.as_str()) {
        Some(name) => name.to_string(),
        None if node.node_type == NodeType::Fkey => node.label.clone(),
        None => strip_paren_suffix(&node.label),
    }
}

/// `canDropTableChildObjectNode` (RH:2423-2459) over `dropTableChildObjectSqlOptionsForNode`.
pub(crate) fn can_drop_table_child(node: &TreeNode, eff: Option<&str>) -> bool {
    let kind = node.node_type.as_str();
    if !matches!(kind, "column" | "index" | "fkey" | "trigger") || node.table_name.is_none() {
        return false;
    }
    if table_child_name(node).trim().is_empty() {
        return false;
    }
    let supports = |flag: &str| eff.is_some_and(|db_type| menu_cap(flag, db_type));
    match kind {
        "column" => supports("eff.dropColumn"),
        "index" => supports("eff.dropIndex"),
        _ => true,
    }
}

/// `label.replace(/\s+\(.+\)$/, "")`.
fn strip_paren_suffix(label: &str) -> String {
    if let Some(open) = label.rfind(" (") {
        if label.ends_with(')') && label.len() > open + 3 {
            return label[..open].trim_end().to_string();
        }
    }
    label.to_string()
}

fn rename_object_type(kind: &str) -> bool {
    matches!(kind, "table" | "view" | "materialized_view" | "procedure" | "function")
}

/// The menu predicates the F2 / Delete keys share (`objects::sidebar`), read without a tree state.
fn with_env<R>(
    node: &TreeNode,
    config: Option<&ConnectionConfig>,
    selection: &[TreeNode],
    f: impl FnOnce(&Env) -> R,
) -> R {
    let (state, layout, shortcuts) = (TreeState::default(), SidebarLayout::default(), ShortcutLabels::default());
    let ctx = MenuContext {
        node,
        config,
        state: &state,
        layout: &layout,
        selection,
        pinned: false,
        shortcuts: &shortcuts,
        clipboard: false,
        table_paste: TablePasteMenu::default(),
    };
    f(&Env::new(&ctx))
}

/// `selectedBatchDropTargets().length` for `node` and `selection` (`sidebarTreeSelection.ts`).
pub(crate) fn batch_drop_target_count(
    node: &TreeNode,
    config: Option<&ConnectionConfig>,
    selection: &[TreeNode],
) -> usize {
    with_env(node, config, selection, |env| env.batch_drop_targets().len())
}

/// `selectedBatchDropTargets()` (`RH:2701-2703`): the selection in visible order when it forms a batch.
pub(crate) fn batch_drop_targets(
    node: &TreeNode,
    config: Option<&ConnectionConfig>,
    selection: &[TreeNode],
) -> Vec<TreeNode> {
    with_env(node, config, selection, |env| env.batch_drop_targets().into_iter().cloned().collect())
}

/// `selectedBatchTableTargets()` (`RH:2705-2708`): several tables, else none. `selectedBatchEmptyTargets`.
pub(crate) fn batch_table_targets(
    node: &TreeNode,
    config: Option<&ConnectionConfig>,
    selection: &[TreeNode],
) -> Vec<TreeNode> {
    with_env(node, config, selection, |env| env.batch_table_targets().into_iter().cloned().collect())
}

/// `selectedBatchTruncateTargets()` (`RH:2710-2713`): the table batch when the type truncates.
pub(crate) fn batch_truncate_targets(
    node: &TreeNode,
    config: Option<&ConnectionConfig>,
    selection: &[TreeNode],
) -> Vec<TreeNode> {
    with_env(node, config, selection, |env| {
        if env.batch_truncate_count() > 0 {
            env.batch_table_targets().into_iter().cloned().collect()
        } else {
            Vec::new()
        }
    })
}

/// `selectedBatchMysqlAutoIncrementTargets()` (`RH:2881-2887`): the table batch of a native MySQL
/// connection (the batch shares one connection, so the filter keeps all or none).
pub(crate) fn batch_auto_increment_targets(
    node: &TreeNode,
    config: Option<&ConnectionConfig>,
    selection: &[TreeNode],
) -> Vec<TreeNode> {
    with_env(node, config, selection, |env| {
        if env.batch_auto_increment_count() > 0 {
            env.batch_table_targets().into_iter().cloned().collect()
        } else {
            Vec::new()
        }
    })
}

/// `canDropMongoIndexNode`.
pub(crate) fn can_drop_mongo_index(node: &TreeNode, config: Option<&ConnectionConfig>) -> bool {
    with_env(node, config, std::slice::from_ref(node), |env| env.can_drop_mongo_index(node))
}

/// `canDropDatabase` (RH:3507-3510).
pub(crate) fn can_drop_database(node: &TreeNode, config: Option<&ConnectionConfig>) -> bool {
    with_env(node, config, std::slice::from_ref(node), |env| {
        env.kind() == "database" && !env.linked() && env.raw_cap("raw.databaseCreate")
    })
}

/// `canDropSchema` (RH:3543-3547).
pub(crate) fn can_drop_schema(node: &TreeNode, config: Option<&ConnectionConfig>) -> bool {
    with_env(node, config, std::slice::from_ref(node), |env| {
        env.kind() == "schema"
            && !env.xugu_synthetic()
            && !env.linked()
            && (env.eff.is_some_and(tables::uses_tree_schema_mode) || env.eff == Some("dameng"))
            && !config_uses_object_tree(env)
    })
}

/// `canRenameDatabase` (RH:3526-3531): a named database row of a writable connection whose type renames.
pub(crate) fn can_rename_database(node: &TreeNode, config: Option<&ConnectionConfig>) -> bool {
    with_env(node, config, std::slice::from_ref(node), |env| {
        env.kind() == "database"
            && node.database.as_deref().is_some_and(|database| !database.is_empty())
            && env.config.is_some()
            && !env.read_only()
            && env.raw_cap("raw.databaseRename")
    })
}

/// `canRenameObject` (RH:3008-3011): a table, view, materialized view, procedure or function whose
/// type renames (`supportsObjectRename` or a source-backed routine rename, `eff.rename:<type>`).
pub(crate) fn can_rename_object(node: &TreeNode, config: Option<&ConnectionConfig>) -> bool {
    with_env(node, config, std::slice::from_ref(node), |env| {
        rename_object_type(env.kind()) && env.eff_cap(&format!("eff.rename:{}", env.kind()))
    })
}

// ------------------------------------------------------------------------------------------ entry

/// The menu of `ctx.node`. Empty when Vue builds nothing (nothing opens).
pub fn menu_for(ctx: &MenuContext) -> Vec<MenuEntry> {
    let env = Env::new(ctx);
    let mut items: Vec<MenuEntry> = Vec::new();
    // 1. Pin toggle (RH:6436-6444).
    if tables::is_pinnable(&env.node.node_type) {
        let key = if ctx.pinned { "contextMenu.unpin" } else { "contextMenu.pin" };
        items.push(MenuEntry::new(key, IconName::Pin, MenuAction::TogglePin));
        if env.has_type_menu() {
            items.push(MenuEntry::sep());
        }
    }
    type Factory = fn(&Env, &mut Vec<MenuEntry>) -> bool;
    let factories: [Factory; 5] = [connection_menu, database_menu, special_menu, object_menu, group_menu];
    for factory in factories {
        if factory(&env, &mut items) {
            return items;
        }
    }
    // 10. Universal Copy Name (RH:6448-6452).
    if env.has_type_menu() {
        items.push(MenuEntry::sep());
        items.push(copy_name_entry(&env));
    }
    items
}

fn copy_name_plain(env: &Env) -> MenuEntry {
    MenuEntry::new("contextMenu.copyName", IconName::Copy, MenuAction::CopyName)
        .shortcut(&env.ctx.shortcuts.copy_selection)
}

/// `copyNameMenuItem` (RH:2204-2217): MySQL objects with a display path get the Name / Full Path submenu.
fn copy_name_entry(env: &Env) -> MenuEntry {
    let connection_name = env.config.map(|config| config.name.as_str()).unwrap_or_default();
    if env.eff == Some("mysql") && copy_display_path(env.node, connection_name).is_some() {
        return MenuEntry::new("contextMenu.copyName", IconName::Copy, MenuAction::None).with_children(vec![
            MenuEntry::new("contextMenu.name", IconName::Copy, MenuAction::CopyName),
            MenuEntry::new("contextMenu.fullPath", IconName::Copy, MenuAction::CopyDisplayPath),
        ]);
    }
    copy_name_plain(env)
}

fn refresh_entry() -> MenuEntry {
    MenuEntry::new("contextMenu.refreshChildren", IconName::RefreshCw, MenuAction::Refresh).shortcut(SHORTCUT_REFRESH)
}

/// `contextMenu.createTable` (`RH:4473`): P3.4 Task 9 (R8).
fn create_table_entry() -> MenuEntry {
    MenuEntry::new("contextMenu.createTable", IconName::Plus, MenuAction::Object(ObjectAction::CreateTable))
}

fn new_query_entry() -> MenuEntry {
    MenuEntry::new("contextMenu.newQuery", IconName::SquareTerminal, MenuAction::NewQuery)
}

fn add_to_ai_entry(env: &Env) -> MenuEntry {
    let count = if env.kind() == "table" { env.table_targets_count() } else { 1 };
    if count > 1 {
        MenuEntry::args(
            "contextMenu.addToAiMultiple",
            vec![("count", count.to_string())],
            IconName::Sparkles,
            MenuAction::Unbuilt("p6:add-to-ai"),
        )
    } else {
        MenuEntry::later("contextMenu.addToAi", IconName::Sparkles, "p6:add-to-ai")
    }
}

/// `savedSqlHistorySubmenu` (RH:5364-5385): the library is empty until P2.4 / P6.
fn sql_history_entry(env: &Env) -> Option<MenuEntry> {
    let node = env.node;
    node.connection_id.as_ref()?;
    let applicable = match env.kind() {
        "connection" => true,
        "database" | "schema" | "table" | "view" => node.database.is_some(),
        _ => false,
    };
    applicable.then(|| {
        let mut empty = MenuEntry::new("contextMenu.noSqlHistory", IconName::Check, MenuAction::None).disabled_if(true);
        empty.icon = None;
        MenuEntry::later("contextMenu.sqlHistory", IconName::ScrollText, "p6:sql-history").with_children(vec![empty])
    })
}

/// `connectionUrlCopyMenuItem(databaseOverride)` (RH:2239-2255): the "Copy Connection Info" submenu
/// of connection and database rows, trimmed to the formats the connection's dialect supports
/// (`connectionUrlCopyFormats`). A database row copies the URL of that database.
fn url_copy_entry(env: &Env) -> Option<MenuEntry> {
    let config = env.config?;
    let formats = connection_url_copy_formats(config);
    if formats.is_empty() {
        return None;
    }
    let database = (env.kind() == "database").then(|| env.node.database.clone()).flatten();
    let children = formats
        .into_iter()
        .map(|format| {
            let mut child = MenuEntry::new(
                format.label_key(),
                IconName::Check,
                MenuAction::CopyConnectionInfo { format, database: database.clone() },
            );
            child.icon = None;
            child
        })
        .collect();
    Some(MenuEntry::new("contextMenu.copyConnectionInfo", IconName::Link2, MenuAction::None).with_children(children))
}

// ------------------------------------------------------------------------- connection and group

const EXPORT_ALL_EXCLUDED: &[&str] = &[
    "redis",
    "mongodb",
    "dynamodb",
    "elasticsearch",
    "easysearch",
    "meilisearch",
    "qdrant",
    "milvus",
    "weaviate",
    "chromadb",
    "etcd",
    "zookeeper",
    "consul",
    "mq",
    "nacos",
];

fn connection_menu(env: &Env, items: &mut Vec<MenuEntry>) -> bool {
    let node = env.node;
    match env.kind() {
        "connection" => {
            let targets = env.connection_targets();
            let connected_targets = targets
                .iter()
                .filter(|target| target.connection_id.as_deref().is_some_and(|id| env.ctx.state.connected.contains(id)))
                .count();
            if env.connecting() {
                items.push(MenuEntry::new("connection.cancelConnecting", IconName::X, MenuAction::CancelConnecting));
            } else if connected_targets > 0 {
                let label = if targets.len() > 1 {
                    MenuLabel::KeyArgs(
                        "contextMenu.closeSelectedConnections",
                        vec![("count", connected_targets.to_string())],
                    )
                } else {
                    MenuLabel::Key("contextMenu.closeConnection")
                };
                items.push(
                    MenuEntry::new("contextMenu.closeConnection", IconName::Unplug, MenuAction::Disconnect)
                        .with_label(label),
                );
                // save_password=false and the password was typed this run (RH:5412).
                if env.config.is_some_and(|config| !config.save_password) && env.connected() {
                    items.push(MenuEntry::new(
                        "connection.disconnectAndForgetPassword",
                        IconName::Unplug,
                        MenuAction::DisconnectAndForget,
                    ));
                }
            } else if !env.connected() {
                items.push(MenuEntry::new("contextMenu.openConnection", IconName::Plug, MenuAction::OpenConnection));
            }
            items.push(MenuEntry::sep());
            items.push(copy_name_plain(env));
            items.extend(url_copy_entry(env));
            items.push(MenuEntry::sep());
            let query_actions = env.eff_cap("eff.queryActions");
            if query_actions {
                items.push(new_query_entry());
                if env.eff_cap("eff.aiContext") {
                    items.push(add_to_ai_entry(env));
                }
            }
            if env.node.connection_id.is_some() && env.raw.is_some_and(supports_connection_database_browser) {
                items.push(MenuEntry::later(
                    "contextMenu.openDatabaseBrowser",
                    IconName::TableProperties,
                    "p3:database-browser",
                ));
            }
            if env.eff == Some("redis") {
                items.push(MenuEntry::new(
                    "contextMenu.instanceInfo",
                    IconName::Info,
                    MenuAction::Redis(RedisMenuAction::InstanceInfo),
                ));
            }
            if query_actions {
                items.extend(sql_history_entry(env));
            }
            if env.config.is_some_and(tables::supports_user_admin) {
                items.push(MenuEntry::later("contextMenu.userAdmin", IconName::UsersRound, "p6:user-admin"));
            }
            if env.raw_cap("raw.processList") {
                items.push(MenuEntry::later("contextMenu.processList", IconName::Activity, "p6:process-list"));
            }
            if env.eff == Some("sqlserver") {
                items.push(MenuEntry::later("contextMenu.sqlServerTrace", IconName::Activity, "p6:sqlserver-trace"));
            }
            if env.eff == Some("nacos") || env.raw_cap("raw.serverDashboard") {
                items.push(MenuEntry::later("contextMenu.serverDashboard", IconName::Gauge, "p6:server-dashboard"));
            }
            if env.eff == Some("dameng") {
                items.push(MenuEntry::later("contextMenu.damengUsers", IconName::UsersRound, "p6:dameng"));
                items.push(MenuEntry::later("contextMenu.damengRoles", IconName::ShieldCheck, "p6:dameng"));
                items.push(MenuEntry::later("contextMenu.damengJobAdmin", IconName::CalendarClock, "p6:dameng"));
            }
            if env.config.is_some_and(|config| config.transport_layers.iter().any(TransportLayerConfig::enabled)) {
                items.push(MenuEntry::new(
                    "contextMenu.copyFinalProxyPort",
                    IconName::Network,
                    MenuAction::CopyFinalProxyPort,
                ));
            }
            if env.raw_cap("raw.sqlFile") {
                items.push(MenuEntry::new("sqlFile.title", IconName::FileCode, MenuAction::RunSqlFile));
            }
            if env.node.connection_id.is_some() && env.raw.is_some_and(|raw| !EXPORT_ALL_EXCLUDED.contains(&raw)) {
                items.push(MenuEntry::new(
                    "contextMenu.exportAllDatabases",
                    IconName::Upload,
                    MenuAction::ExportAllDatabases,
                ));
            }
            if env.raw_cap("raw.scheduledBackup") {
                items.push(MenuEntry::later("databaseBackup.title", IconName::CalendarClock, "p6:scheduled-backups"));
            }
            if let Some(label) = create_namespace_label(env) {
                items.push(MenuEntry::new(label, IconName::Plus, create_namespace_action(env)));
            }
            if env.raw == Some("nacos") && !env.read_only() {
                items.push(MenuEntry::later("nacos.createNamespace", IconName::FolderPlus, "p6:nacos"));
            }
            items.push(MenuEntry::sep());
            items.push(move_to_group_entry(env));
            items.push(refresh_entry());
            for entry in visible_filter_entries(env) {
                items.push(entry);
            }
            if env.raw == Some("nacos") {
                items.push(MenuEntry::later(
                    "nacos.nacosVisibleNamespacesTitle",
                    IconName::ListFilter,
                    "p2.8:visible-objects",
                ));
            }
            items.push(
                MenuEntry::new("contextMenu.editConnection", IconName::Pencil, MenuAction::EditConnection)
                    .shortcut(&env.ctx.shortcuts.edit_connection),
            );
            if let Some(config) = env.config {
                if connection_file_path(config).is_some() {
                    items.push(MenuEntry::new(
                        "contextMenu.revealDatabaseFile",
                        IconName::FolderOpen,
                        MenuAction::RevealDatabaseFile,
                    ));
                }
                if can_backup_sqlite(config, env.connected()) {
                    items.push(MenuEntry::new(
                        "contextMenu.backupSqliteDatabase",
                        IconName::HardDriveDownload,
                        MenuAction::Object(ObjectAction::BackupSqlite),
                    ));
                    let ssh = config
                        .transport_layers
                        .iter()
                        .any(|layer| layer.enabled() && matches!(layer, TransportLayerConfig::Ssh(_)));
                    if ssh {
                        items.push(MenuEntry::new(
                            "contextMenu.restoreSqliteDatabase",
                            IconName::HardDriveDownload,
                            MenuAction::Object(ObjectAction::RestoreSqlite),
                        ));
                    }
                }
            }
            items.push(duplicate_entry(env));
            items.push(MenuEntry::sep());
            items.push(delete_connection_entry(env));
            true
        }
        "connection-group" => {
            items.push(copy_name_plain(env));
            items.push(MenuEntry::sep());
            items.push(MenuEntry::new("toolbar.newConnection", IconName::Plus, MenuAction::NewConnectionInGroup));
            items.push(MenuEntry::new("connectionGroup.newGroup", IconName::FolderPlus, MenuAction::NewSubgroup));
            let connected = group_connected_connections(env.ctx.layout, env.ctx.state, &node.id).len();
            items.push(
                MenuEntry::args(
                    "connectionGroup.closeConnections",
                    vec![("count", connected.to_string())],
                    IconName::Unplug,
                    MenuAction::DisconnectGroup,
                )
                .disabled_if(connected == 0),
            );
            items.push(MenuEntry::sep());
            items.push(
                MenuEntry::new("connectionGroup.renameGroup", IconName::Pencil, MenuAction::RenameGroup)
                    .shortcut(SHORTCUT_RENAME),
            );
            items.push(MenuEntry::sep());
            items.push(delete_group_entry(env));
            true
        }
        _ => false,
    }
}

/// The connected connections under a group and its subgroups (`connectionGroupDisconnectTargets`,
/// useSidebarConnectionMutationRuntime.ts:274-285).
pub fn group_connected_connections(layout: &SidebarLayout, state: &TreeState, group_id: &str) -> Vec<String> {
    layout
        .connection_ids_in_groups(&[group_id.to_string()])
        .into_iter()
        .filter(|id| state.connected.contains(id))
        .collect()
}

fn duplicate_entry(env: &Env) -> MenuEntry {
    let count = env.connection_targets().len();
    if count > 1 {
        MenuEntry::args(
            "contextMenu.duplicateSelectedConnections",
            vec![("count", count.to_string())],
            IconName::CopyPlus,
            MenuAction::DuplicateConnection,
        )
    } else {
        MenuEntry::new("contextMenu.duplicateConnection", IconName::CopyPlus, MenuAction::DuplicateConnection)
    }
}

fn delete_connection_entry(env: &Env) -> MenuEntry {
    let count = env.connection_targets().len();
    let entry = if count > 1 {
        MenuEntry::args(
            "contextMenu.deleteSelectedConnections",
            vec![("count", count.to_string())],
            IconName::Trash2,
            MenuAction::DeleteConnection,
        )
    } else {
        MenuEntry::new("contextMenu.deleteConnection", IconName::Trash2, MenuAction::DeleteConnection)
    };
    entry.shortcut(SHORTCUT_DELETE).destructive()
}

fn delete_group_entry(env: &Env) -> MenuEntry {
    let selection = &env.ctx.selection;
    let all_groups = selection.len() > 1
        && selection.iter().any(|node| node.id == env.node.id)
        && selection.iter().all(|node| node.node_type == NodeType::ConnectionGroup);
    let count = if all_groups { selection.len() } else { 1 };
    let entry = if count > 1 {
        MenuEntry::args(
            "connectionGroup.deleteSelectedGroups",
            vec![("count", count.to_string())],
            IconName::Trash2,
            MenuAction::DeleteGroup,
        )
    } else {
        MenuEntry::new("connectionGroup.deleteGroup", IconName::Trash2, MenuAction::DeleteGroup)
    };
    entry.shortcut(SHORTCUT_DELETE).destructive()
}

/// RH:5496-5516: the Move to Group submenu, or "Move to New Group" when there is nowhere else to go.
fn move_to_group_entry(env: &Env) -> MenuEntry {
    let targets = env.connection_targets();
    let group_of = |target: &TreeNode| -> Option<String> {
        target.connection_id.as_deref().and_then(|id| env.ctx.layout.connection_group(id)).flatten().map(str::to_string)
    };
    let all_in =
        |group: Option<&str>| !targets.is_empty() && targets.iter().all(|target| group_of(target).as_deref() == group);
    let groups = env.ctx.layout.group_destination_rows();
    if !groups.is_empty() || !all_in(None) {
        let mut children: Vec<MenuEntry> = groups
            .iter()
            .map(|group| {
                let mut entry =
                    MenuEntry::new("", IconName::FolderOpen, MenuAction::MoveToGroup(Some(group.id.clone())))
                        .with_label(MenuLabel::Literal(group.name.clone()))
                        .disabled_if(all_in(Some(&group.id)));
                entry.indent = group.depth;
                entry.title = Some(group.path.join(" / "));
                entry
            })
            .collect();
        if !all_in(None) {
            children.push(MenuEntry::sep());
            let mut ungrouped =
                MenuEntry::new("connectionGroup.ungrouped", IconName::Check, MenuAction::MoveToGroup(None));
            ungrouped.icon = None;
            children.push(ungrouped);
        }
        children.push(MenuEntry::sep());
        children.push(MenuEntry::new("connectionGroup.newGroup", IconName::FolderPlus, MenuAction::MoveToNewGroup));
        MenuEntry::new("connectionGroup.moveToGroup", IconName::FolderInput, MenuAction::None).with_children(children)
    } else {
        MenuEntry::new("connectionGroup.moveToNewGroup", IconName::FolderPlus, MenuAction::MoveToNewGroup)
    }
}

/// `sidebarConnectionVisibleFilterMenu` (sidebarVisibleFilterMenu.ts:19-31).
fn visible_filter_entries(env: &Env) -> Vec<MenuEntry> {
    let can_databases = env.raw_cap("raw.visibleDatabases");
    let can_schemas = env.raw_cap("raw.visibleSchemas:connection");
    let schemas_entry = || MenuEntry::new("visibleSchemas.title", IconName::ListFilter, MenuAction::VisibleSchemas);
    let objects_entry =
        || MenuEntry::new("contextMenu.configureVisibleObjects", IconName::ListFilter, MenuAction::VisibleObjects);
    if !can_databases {
        return if can_schemas { vec![schemas_entry()] } else { Vec::new() };
    }
    if env.raw_cap("raw.visibleSchemaFilter") {
        return vec![schemas_entry()];
    }
    let mut entries = vec![objects_entry()];
    if can_schemas {
        entries.push(schemas_entry());
    }
    entries
}

/// `canCreateConnectionNamespace` and `connectionNamespaceCreationLabel` (RH:3469-3472, 3490-3505).
fn create_namespace_label(env: &Env) -> Option<&'static str> {
    let config = env.config?;
    if env.kind() != "connection" || !env.raw_cap("raw.createNamespace") || config.read_only {
        return None;
    }
    let db_type = config.db_type.as_str();
    let memory_or_secret =
        db_type == "sqlite" && (config.host.trim().eq_ignore_ascii_case(":memory:") || !config.password.is_empty());
    let legacy_mongo = db_type == "mongodb"
        && matches!(
            config.driver_profile.as_deref().map(|p| p.trim().to_lowercase()).as_deref(),
            Some("mongodb-legacy" | "mongodb_legacy" | "legacy")
        );
    if memory_or_secret || legacy_mongo {
        return None;
    }
    let attach = env.raw_cap("raw.namespaceAttach");
    Some(if attach && db_type == "duckdb" {
        "contextMenu.createDuckDbFile"
    } else if attach && db_type == "sqlite" {
        "contextMenu.attachSqliteDatabase"
    } else if env.raw_cap("raw.namespaceSchema") {
        "contextMenu.createSchema"
    } else {
        "contextMenu.createDatabase"
    })
}

/// What the connection row's create entry runs (P3.2 Task 7): the database dialog, the connection-level
/// schema or the SQLite attach. DuckDB "Create file" needs the sidecar Lite lacks (R8) and MongoDB's
/// create database is P5; both stay disabled.
fn create_namespace_action(env: &Env) -> MenuAction {
    use crate::objects::db_admin::{connection_namespace_creation, NamespaceCreation};
    match env.config.and_then(connection_namespace_creation) {
        Some(NamespaceCreation::AttachDuckDb) => MenuAction::Unbuilt("lite:duckdb-file"),
        Some(NamespaceCreation::MongoDatabase) => MenuAction::Unbuilt("p5:mongo-database"),
        _ => MenuAction::Object(ObjectAction::CreateNamespace),
    }
}

/// `connectionFilePath` (connectionFile.ts:29-43) for the file databases.
pub(crate) fn connection_file_path(config: &ConnectionConfig) -> Option<String> {
    match config.db_type.as_str() {
        "sqlite" | "duckdb" | "access" => {
            let host = config.host.trim();
            (!host.is_empty() && host != ":memory:").then(|| host.to_string())
        }
        _ => None,
    }
}

/// `canBackupSqliteDatabase` (useSidebarConnectionMutationRuntime.ts:186-190).
fn can_backup_sqlite(config: &ConnectionConfig, connected: bool) -> bool {
    if config.db_type.as_str() != "sqlite" {
        return false;
    }
    let host = config.host.trim();
    !host.is_empty() && (!host.eq_ignore_ascii_case(":memory:") || connected)
}

// ------------------------------------------------------------------------------ database, schema

fn database_menu(env: &Env, items: &mut Vec<MenuEntry>) -> bool {
    if !matches!(env.kind(), "database" | "schema") {
        return false;
    }
    let node = env.node;
    if env.xugu_synthetic() {
        items.push(copy_name_plain(env));
        items.push(MenuEntry::sep());
        items.push(refresh_entry());
        return true;
    }
    if env.eff == Some("hbase") {
        items.push(copy_name_plain(env));
        if env.can_create_table() {
            items.push(MenuEntry::sep());
            // HBase is not in Lite (R8).
            items.push(MenuEntry::later("contextMenu.createTable", IconName::Plus, "lite:hbase"));
        }
        items.push(refresh_entry());
        return true;
    }
    // `canCloseDatabaseConnection`: the database's children were loaded (no query tabs yet).
    if env.kind() == "database"
        && node.connection_id.is_some()
        && env.has_database()
        && env.ctx.state.loaded.contains(&node.id)
    {
        items.insert(0, MenuEntry::sep());
        items.insert(
            0,
            MenuEntry::new(
                "contextMenu.closeDatabaseConnection",
                IconName::Unplug,
                MenuAction::CloseDatabaseConnection,
            ),
        );
    }
    items.push(copy_name_entry(env));
    items.extend(url_copy_entry(env));
    items.push(MenuEntry::sep());
    if env.node.connection_id.is_some() && supports_object_browser_tree_node(env.raw, &node.node_type) {
        items.push(MenuEntry::later("contextMenu.openObjectBrowser", IconName::TableProperties, "p3:object-browser"));
    }
    if env.eff_cap("eff.queryActions") {
        items.push(new_query_entry());
        if env.kind() == "database" && env.eff_cap("eff.aiContext") {
            items.push(add_to_ai_entry(env));
        }
        items.extend(sql_history_entry(env));
    }
    if env.kind() == "database" && env.eff != Some("cloudflare-d1") {
        items.push(default_database_entry(env));
    }
    if env.kind() == "schema" {
        items.push(if env.is_default_schema() {
            MenuEntry::new("contextMenu.clearDefaultSchema", IconName::Database, MenuAction::ClearDefaultSchema)
        } else {
            MenuEntry::new("contextMenu.setDefaultSchema", IconName::Database, MenuAction::SetDefaultSchema)
        });
    }
    if env.kind() == "database"
        && env.has_database()
        && !env.linked()
        && !env.read_only()
        && env.raw_cap("raw.editDatabaseProperties")
    {
        items.push(MenuEntry::new(
            "contextMenu.editDatabaseProperties",
            IconName::SquarePen,
            MenuAction::Object(ObjectAction::EditDatabaseProperties),
        ));
    }
    if env.kind() == "database" && env.has_database() && !env.read_only() && env.raw_cap("raw.databaseRename") {
        items.push(
            MenuEntry::new(
                "contextMenu.renameDatabase",
                IconName::Pencil,
                MenuAction::Object(ObjectAction::RenameDatabase),
            )
            .shortcut(SHORTCUT_RENAME),
        );
    }
    if env.can_create_table() {
        items.push(create_table_entry());
    }
    if env.can_import() {
        items.push(MenuEntry::new("contextMenu.importData", IconName::Download, MenuAction::OpenTableImport));
    }
    if env.kind() == "database"
        && !env.read_only()
        && env.has_database()
        && !env.linked()
        && env.raw_cap("raw.createSchema:database")
        && !config_uses_object_tree(env)
    {
        items.push(MenuEntry::new(
            "contextMenu.createSchema",
            IconName::Plus,
            MenuAction::Object(ObjectAction::CreateSchema),
        ));
    }
    if env.kind() == "schema"
        && env.has_database()
        && !env.xugu_synthetic()
        && !env.read_only()
        && env.eff_cap("eff.schemaComment")
    {
        items.push(MenuEntry::new(
            "contextMenu.editSchemaComment",
            IconName::SquarePen,
            MenuAction::Object(ObjectAction::EditSchemaComment),
        ));
    }
    if env.raw_cap("raw.sqlFile") {
        items.push(MenuEntry::new("sqlFile.title", IconName::FileCode, MenuAction::RunSqlFile));
    }
    if env.has_database() && env.eff_cap("eff.diagram") {
        items.push(MenuEntry::new("diagram.open", IconName::Network, MenuAction::OpenDiagram));
        items.push(MenuEntry::later("docs.title", IconName::BookOpen, "p4:docs"));
    }
    if env.has_database() && env.eff_cap("eff.databaseSearch") {
        items.push(MenuEntry::later("databaseSearch.open", IconName::Search, "p4:database-search"));
    }
    items.push(refresh_entry());
    if env.kind() == "database" && env.has_database() && env.raw_cap("raw.visibleSchemas:database") {
        items.push(MenuEntry::new("visibleSchemas.title", IconName::ListFilter, MenuAction::VisibleSchemas));
    }
    items.push(MenuEntry::sep());
    items.push(data_transfer_entry());
    items.push(MenuEntry::later("diff.title", IconName::ArrowRightLeft, "p4:schema-diff"));
    items.push(MenuEntry::later("dataCompare.title", IconName::ArrowRightLeft, "p4:data-compare"));
    items.push(export_database_entry());
    let can_drop_database = env.kind() == "database" && !env.linked() && env.raw_cap("raw.databaseCreate");
    if can_drop_database {
        items.push(MenuEntry::sep());
        items.push(more_actions(vec![MenuEntry::new(
            "contextMenu.dropDatabase",
            IconName::Trash2,
            MenuAction::Object(ObjectAction::DropDatabase),
        )
        .shortcut(SHORTCUT_DELETE)
        .destructive()]));
    }
    let can_drop_schema = env.kind() == "schema"
        && !env.xugu_synthetic()
        && !env.linked()
        && (env.eff.is_some_and(tables::uses_tree_schema_mode) || env.eff == Some("dameng"))
        && !config_uses_object_tree(env);
    if can_drop_schema {
        items.push(MenuEntry::sep());
        items.push(
            MenuEntry::new("contextMenu.dropSchema", IconName::Trash2, MenuAction::Object(ObjectAction::DropSchema))
                .shortcut(SHORTCUT_DELETE)
                .destructive(),
        );
    }
    true
}

fn config_uses_object_tree(env: &Env) -> bool {
    env.config.is_some_and(tables::uses_database_object_tree_mode)
}

fn default_database_entry(env: &Env) -> MenuEntry {
    if env.is_default_database() {
        MenuEntry::new("contextMenu.clearDefaultDatabase", IconName::Database, MenuAction::ClearDefaultDatabase)
    } else {
        MenuEntry::new("contextMenu.setDefaultDatabase", IconName::Database, MenuAction::SetDefaultDatabase)
    }
}

/// `moreActionsSubmenu` (RH:5322-5329).
fn more_actions(children: Vec<MenuEntry>) -> MenuEntry {
    MenuEntry::new("common.more", IconName::ListTree, MenuAction::None).destructive().with_children(children)
}

// --------------------------------------------------------------------------------------- special

fn view_data_entry() -> MenuEntry {
    MenuEntry::new("contextMenu.viewData", IconName::TableProperties, MenuAction::ViewData)
}

/// `contextMenu.viewDdl` on a table, view or materialized view row (`ViewDdl`, P3.5 Task 2).
fn view_ddl_entry() -> MenuEntry {
    MenuEntry::new("contextMenu.viewDdl", IconName::FileCode, MenuAction::Object(ObjectAction::ViewDdl))
}

/// `openObjectSourceDialog(false)` (`RH:6028-6035` and the routine, trigger, sequence, package and job rows).
fn view_source_entry() -> MenuEntry {
    MenuEntry::new("contextMenu.viewSource", IconName::CodeXml, MenuAction::Object(ObjectAction::ViewSource))
}

/// `emit("open-settings", "navigation")` (`RH:6035`, `:6225`).
fn change_open_mode_entry() -> MenuEntry {
    MenuEntry::new("contextMenu.changeOpenMode", IconName::Settings2, MenuAction::Object(ObjectAction::ChangeOpenMode))
}

/// View Data of a document / key-value / vector node: its browser tab is a later plan.
fn browser_view_data_entry() -> MenuEntry {
    MenuEntry::later("contextMenu.viewData", IconName::TableProperties, "p5:browser-data")
}

/// View Data of a `mongo-collection` row (`RH:5918`): its document browser tab (P5.5 Task 2).
fn mongo_view_data_entry() -> MenuEntry {
    MenuEntry::new(
        "contextMenu.viewData",
        IconName::TableProperties,
        MenuAction::Document(DocumentMenuAction::ViewData),
    )
}

fn view_data_in_new_tab_entry() -> MenuEntry {
    MenuEntry::new("contextMenu.openInNewDataTab", IconName::CopyPlus, MenuAction::ViewDataInNewTab)
}

/// "Data Transfer" on a database, schema or mongo-db row (`openTransfer`, `RH:5723`, `:5862`): shown
/// unconditionally, as Vue does.
fn data_transfer_entry() -> MenuEntry {
    MenuEntry::new("transfer.dataTransfer", IconName::ArrowRightLeft, MenuAction::OpenDataTransfer)
}

/// Paste Table (`openPasteTableDialog`, `RH:4447-4460`). A clipboard from another context is a transfer,
/// which the hand-off tries first (`openTransferFromTreeClipboard`); otherwise the paste dialog.
fn paste_table_entry(env: &Env) -> MenuEntry {
    let action = if env.ctx.table_paste.can_transfer {
        MenuAction::TransferTreeClipboard
    } else {
        MenuAction::Object(ObjectAction::PasteTable)
    };
    MenuEntry::new("contextMenu.pasteTable", IconName::Clipboard, action)
}

fn paste_file_entry(env: &Env) -> MenuEntry {
    let target = env.node.connection_id.is_some() && env.node.database.is_some();
    MenuEntry::new("savedSql.pasteFile", IconName::Clipboard, MenuAction::SavedSqlPaste)
        .shortcut(&env.ctx.shortcuts.paste_selection)
        .disabled_if(!env.ctx.clipboard || !target)
}

fn special_menu(env: &Env, items: &mut Vec<MenuEntry>) -> bool {
    let node = env.node;
    match env.kind() {
        "saved-sql-root" => {
            items.push(paste_file_entry(env));
            true
        }
        "saved-sql-file" => {
            items.push(MenuEntry::new("savedSql.open", IconName::FileCode, MenuAction::SavedSqlOpen));
            items.push(MenuEntry::sep());
            items.push(
                MenuEntry::new("savedSql.copyFile", IconName::Copy, MenuAction::SavedSqlCopy)
                    .shortcut(&env.ctx.shortcuts.copy_selection),
            );
            items.push(paste_file_entry(env));
            items.push(MenuEntry::new("sqlLibrary.exportFile", IconName::Upload, MenuAction::SavedSqlExport));
            items.push(MenuEntry::sep());
            items.push(
                MenuEntry::new("savedSql.renameFile", IconName::Pencil, MenuAction::SavedSqlRename)
                    .shortcut(SHORTCUT_RENAME),
            );
            items.push(MenuEntry::sep());
            items.push(
                MenuEntry::new("savedSql.deleteFile", IconName::Trash2, MenuAction::SavedSqlDelete)
                    .shortcut(SHORTCUT_DELETE)
                    .destructive(),
            );
            true
        }
        "group-tables" if env.eff == Some("hbase") => {
            if env.can_create_table() {
                items.push(MenuEntry::later("contextMenu.createTable", IconName::Plus, "lite:hbase"));
                items.push(MenuEntry::sep());
            }
            items.push(copy_name_plain(env));
            items.push(refresh_entry());
            true
        }
        "table" if env.eff == Some("hbase") => {
            items.push(copy_name_plain(env));
            items.push(MenuEntry::sep());
            // HBase opens its own tab kind (`SO:35-43`), a later plan.
            items.push(MenuEntry::later("contextMenu.viewData", IconName::TableProperties, "lite:hbase-data"));
            items.push(
                MenuEntry::later("contextMenu.openInNewDataTab", IconName::CopyPlus, "lite:hbase-data")
                    .shortcut(&env.ctx.shortcuts.open_data_in_new_tab),
            );
            items.push(refresh_entry());
            if !env.read_only() {
                items.push(MenuEntry::sep());
                items.push(
                    MenuEntry::later("hbase.deleteTable", IconName::Trash2, "lite:hbase")
                        .shortcut(SHORTCUT_DELETE)
                        .destructive(),
                );
            }
            true
        }
        "nacos-access-control"
        | "etcd-root"
        | "etcd-dashboard"
        | "etcd-access-control"
        | "zookeeper-root"
        | "consul-root"
        | "consul-overview" => {
            items.push(MenuEntry::new("contextMenu.openConnection", IconName::Database, MenuAction::OpenConnection));
            true
        }
        "user-admin" => {
            items.push(MenuEntry::later("contextMenu.openUserAdmin", IconName::UsersRound, "p6:user-admin"));
            true
        }
        "dameng-job-admin" => {
            items.push(MenuEntry::later("contextMenu.openDamengJobAdmin", IconName::CalendarClock, "p6:dameng"));
            true
        }
        "redis-db" | "mongo-db" | "vector-database" => {
            items.push(new_query_entry());
            if env.kind() == "mongo-db"
                && env.node.connection_id.is_some()
                && env.raw.is_some_and(|raw| supports_object_browser_tree_node(Some(raw), &node.node_type))
            {
                items.push(MenuEntry::later(
                    "contextMenu.openObjectBrowser",
                    IconName::TableProperties,
                    "p3:object-browser",
                ));
            }
            items.push(default_database_entry(env));
            if env.kind() == "mongo-db" {
                items.push(MenuEntry::sep());
                items.push(data_transfer_entry());
            }
            if env.kind() == "redis-db" {
                items.push(MenuEntry::sep());
                items.push(MenuEntry::new(
                    "redis.setDatabaseAlias",
                    IconName::Pencil,
                    MenuAction::Redis(RedisMenuAction::SetAlias),
                ));
                items.push(
                    MenuEntry::new("redis.flushDb", IconName::Eraser, MenuAction::Redis(RedisMenuAction::FlushDb))
                        .destructive(),
                );
            }
            let drop_mongo = env.kind() == "mongo-db" && env.has_database() && env.mongo_mutations();
            let drop_milvus = env.kind() == "vector-database"
                && env.has_database()
                && node.database.as_deref() != Some("default")
                && env
                    .config
                    .is_some_and(|config| config.db_type.as_str() == "milvus" && config.database != node.database);
            if drop_mongo || drop_milvus {
                items.push(MenuEntry::sep());
                // The MongoDB / Milvus database drop is P5 (R14).
                items.push(
                    MenuEntry::later("contextMenu.dropDatabase", IconName::Trash2, "p5:drop-database")
                        .shortcut(SHORTCUT_DELETE)
                        .destructive(),
                );
            }
            true
        }
        "dynamodb-table" => {
            items.push(copy_name_plain(env));
            items.push(MenuEntry::sep());
            items.push(browser_view_data_entry());
            true
        }
        "mongo-collection" => {
            let mutable = env.has_database() && env.node.connection_id.is_some() && env.mongo_mutations();
            let system = node.label.starts_with("system.");
            let plain = env.collection_kind() == "collection";
            items.push(copy_name_plain(env));
            items.push(MenuEntry::sep());
            items.push(mongo_view_data_entry());
            items.push(new_query_entry());
            if !node.label.is_empty() && env.has_database() && env.mongo_index_mutations() {
                items.push(MenuEntry::later(
                    "contextMenu.manageMongoIndexes",
                    IconName::PencilRuler,
                    "p5:mongo-indexes",
                ));
            }
            if mutable && env.mongo_native() && plain && !system {
                items.push(
                    MenuEntry::later("contextMenu.renameObject", IconName::Pencil, "p5:rename-collection")
                        .shortcut(SHORTCUT_RENAME),
                );
            }
            if mutable && plain && !system {
                items.push(MenuEntry::later("contextMenu.cloneCollection", IconName::CopyPlus, "p5:clone-collection"));
            }
            // The MongoDB import / export is P5 (R14).
            items.push(MenuEntry::later("contextMenu.importData", IconName::Download, "p5:mongo-import-export"));
            items.push(
                MenuEntry::later("contextMenu.exportData", IconName::Upload, "p5:mongo-import-export").with_children(
                    vec![
                        MenuEntry::plain("CSV", MenuAction::Unbuilt("p5:mongo-import-export")),
                        MenuEntry::plain("NDJSON", MenuAction::Unbuilt("p5:mongo-import-export")),
                    ],
                ),
            );
            if mutable {
                items.push(MenuEntry::sep());
                items.push(
                    MenuEntry::later("contextMenu.dropCollection", IconName::Trash2, "p5:drop-collection")
                        .shortcut(SHORTCUT_DELETE)
                        .destructive(),
                );
            }
            true
        }
        "elasticsearch-index" | "vector-collection" => {
            items.push(copy_name_plain(env));
            items.push(MenuEntry::sep());
            items.push(browser_view_data_entry());
            items.push(new_query_entry());
            let milvus = env.kind() == "vector-collection"
                && env.has_database()
                && env.config.is_some_and(|config| config.db_type.as_str() == "milvus");
            if milvus {
                items.push(
                    MenuEntry::later("contextMenu.renameObject", IconName::Pencil, "p5:rename-collection")
                        .shortcut(SHORTCUT_RENAME),
                );
            }
            let es_protocol =
                env.kind() == "elasticsearch-index" && matches!(env.raw, Some("elasticsearch" | "easysearch"));
            if es_protocol {
                items.push(MenuEntry::sep());
                items.push(MenuEntry::later(
                    "contextMenu.elasticsearchViewMapping",
                    IconName::Braces,
                    "p5:elasticsearch-index",
                ));
                items.push(MenuEntry::later(
                    "contextMenu.elasticsearchViewSettings",
                    IconName::Settings2,
                    "p5:elasticsearch-index",
                ));
                items.push(MenuEntry::later(
                    "contextMenu.elasticsearchViewStats",
                    IconName::ChartColumn,
                    "p5:elasticsearch-index",
                ));
                items.push(MenuEntry::sep());
                items.push(
                    MenuEntry::later("contextMenu.elasticsearchClearIndex", IconName::Eraser, "p5:elasticsearch-index")
                        .destructive(),
                );
            }
            if milvus {
                items.push(MenuEntry::sep());
                items.push(
                    MenuEntry::later("contextMenu.dropCollection", IconName::Trash2, "p5:drop-collection")
                        .shortcut(SHORTCUT_DELETE)
                        .destructive(),
                );
            }
            true
        }
        "extension" => {
            items.push(MenuEntry::later("extension.viewDetails", IconName::Info, "p3:extension-details"));
            items.push(MenuEntry::sep());
            items.push(copy_name_plain(env));
            true
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------------------- objects

fn generate_sql_entry(table: bool) -> MenuEntry {
    let mut children = vec![MenuEntry::plain("SELECT", MenuAction::GenerateSql(GenerateSql::Select))];
    children[0].icon = Some(IconName::SquareTerminal);
    let mut push = |label: &'static str, icon: IconName, action: MenuAction| {
        let mut child = MenuEntry::plain(label, action);
        child.icon = Some(icon);
        children.push(child);
    };
    if table {
        push("INSERT", IconName::FilePlus, MenuAction::GenerateSql(GenerateSql::Insert));
        push("UPDATE", IconName::SquarePen, MenuAction::GenerateSql(GenerateSql::Update));
        push("DELETE", IconName::ListX, MenuAction::GenerateSql(GenerateSql::Delete));
    }
    // The DDL text goes through the SQL formatter engine (P2.8, ruling R1).
    push("DDL", IconName::FileCode, MenuAction::GenerateSql(GenerateSql::Ddl));
    MenuEntry::new("contextMenu.generateSql", IconName::FilePlus, MenuAction::None).with_children(children)
}

/// `contextMenu.exportDatabase` (`RH:5726`, `RH:6086`).
fn export_database_entry() -> MenuEntry {
    MenuEntry::new("contextMenu.exportDatabase", IconName::Upload, MenuAction::ExportDatabase)
}

/// `exportDataSubmenu` (`RH:5296-5309`, P3.8 Task 7): a parent that only opens its children, whose
/// count is `selectedDataExportTargetCount` (R11).
fn export_data_entry(env: &Env, include_sql_insert: bool) -> MenuEntry {
    let count = env.data_export_count();
    let format =
        |label: &'static str, format: ExportDataFormat| MenuEntry::plain(label, MenuAction::ExportData(format));
    let mut children = vec![format("CSV", ExportDataFormat::Csv), format("JSON", ExportDataFormat::Json)];
    if include_sql_insert {
        children.push(format("SQL INSERT", ExportDataFormat::Sql));
    }
    children.push(format("XLSX", ExportDataFormat::Xlsx));
    let entry = if count > 1 {
        MenuEntry::args(
            "contextMenu.exportDataMultiple",
            vec![("count", count.to_string())],
            IconName::Upload,
            MenuAction::None,
        )
    } else {
        MenuEntry::new("contextMenu.exportData", IconName::Upload, MenuAction::None)
    };
    entry.with_children(children)
}

fn object_menu(env: &Env, items: &mut Vec<MenuEntry>) -> bool {
    let node = env.node;
    match env.kind() {
        "table" | "view" | "materialized_view" => {
            if env.eff == Some("victoriametrics") && env.kind() == "table" {
                items.push(copy_name_plain(env));
                items.push(MenuEntry::sep());
                items.push(view_data_entry());
                items.push(view_data_in_new_tab_entry());
                items.push(new_query_entry());
                if env.eff_cap("eff.aiContext") {
                    items.push(add_to_ai_entry(env));
                }
                items.push(MenuEntry::sep());
                items.push(export_data_entry(env, false));
                items.push(refresh_entry());
                return true;
            }
            let is_view = env.kind() != "table";
            let mut destructive: Vec<MenuEntry> = Vec::new();
            items.push(copy_name_entry(env));
            items.push(new_query_entry());
            if env.kind() == "table" && env.eff_cap("eff.aiContext") {
                items.push(add_to_ai_entry(env));
            }
            items.push(MenuEntry::sep());
            items.push(view_data_entry());
            items.push(view_data_in_new_tab_entry().shortcut(&env.ctx.shortcuts.open_data_in_new_tab));
            if env.kind() == "table" {
                items.push(view_ddl_entry());
            }
            if env.eff_cap(&format!("eff.dependencies:{}", env.kind())) {
                items.push(MenuEntry::later("contextMenu.viewDependencies", IconName::Network, "p4:dependencies"));
            }
            if is_view {
                items.push(MenuEntry::new(
                    "contextMenu.editView",
                    IconName::Pencil,
                    MenuAction::Object(ObjectAction::EditView),
                ));
                items.push(view_source_entry());
                items.push(view_ddl_entry());
                items.push(change_open_mode_entry());
            }
            if env.can_edit_structure() {
                items.push(MenuEntry::new(
                    "contextMenu.editStructure",
                    IconName::PencilRuler,
                    MenuAction::Object(ObjectAction::EditStructure),
                ));
            }
            if rename_object_type(env.kind()) && env.eff_cap(&format!("eff.rename:{}", env.kind())) {
                items.push(
                    MenuEntry::new(
                        "contextMenu.renameObject",
                        IconName::Pencil,
                        MenuAction::Object(ObjectAction::Rename),
                    )
                    .shortcut(SHORTCUT_RENAME),
                );
            }
            if is_view {
                destructive.push(
                    MenuEntry::new("contextMenu.dropView", IconName::Trash2, env.drop_action(ObjectAction::DropObject))
                        .with_label(env.drop_label("contextMenu.dropView"))
                        .shortcut(SHORTCUT_DELETE)
                        .destructive(),
                );
            }
            items.push(generate_sql_entry(env.is_table_not_view()));
            items.extend(sql_history_entry(env).filter(|_| matches!(env.kind(), "table" | "view")));
            if env.has_database() && env.eff_cap("eff.diagram") {
                items.push(MenuEntry::new("diagram.open", IconName::Network, MenuAction::OpenDiagram));
            }
            if env.can_import() {
                items.push(MenuEntry::new("contextMenu.importData", IconName::Download, MenuAction::OpenTableImport));
            }
            if env.is_table_not_view() {
                items.push(MenuEntry::later("dataCompare.title", IconName::ArrowRightLeft, "p4:data-compare"));
            }
            items.push(MenuEntry::sep());
            items.push(export_data_entry(env, true));
            items.push(export_database_entry());
            items.push(MenuEntry::new(
                "contextMenu.exportStructure",
                IconName::FileCode,
                MenuAction::Object(ObjectAction::ExportStructure),
            ));
            items.push(
                MenuEntry::new("contextMenu.copyStructureAs", IconName::Clipboard, MenuAction::None).with_children(
                    vec![
                        MenuEntry::new(
                            "contextMenu.copyStructureAsTsv",
                            IconName::Check,
                            MenuAction::Object(ObjectAction::CopyStructureTsv),
                        ),
                        MenuEntry::new(
                            "contextMenu.copyStructureAsMarkdown",
                            IconName::Check,
                            MenuAction::Object(ObjectAction::CopyStructureMarkdown),
                        ),
                    ],
                ),
            );
            if let Some(last) = items.last_mut() {
                for child in &mut last.children {
                    child.icon = None;
                }
            }
            if env.is_table_not_view() {
                items.push(MenuEntry::sep());
                // `duplicateStructure` (RH:6091); VictoriaMetrics is refused by the action (RH:4286).
                items.push(MenuEntry::new(
                    "contextMenu.duplicateStructure",
                    IconName::CopyPlus,
                    MenuAction::Object(ObjectAction::DuplicateStructure),
                ));
                // `treeTableClipboardMenuItems` (RH:6312-6329).
                if env.eff != Some("victoriametrics") {
                    let copy = MenuEntry::new("contextMenu.copyTable", IconName::Copy, MenuAction::CopySelection);
                    let state =
                        env.ctx.table_paste.state.filter(|_| node.connection_id.is_some() && env.has_database());
                    match state {
                        None | Some(TableClipboardMenuState::Copy) => items.push(copy),
                        Some(TableClipboardMenuState::Paste) => items.push(paste_table_entry(env)),
                        Some(TableClipboardMenuState::CopyAndPaste) => items.extend([copy, paste_table_entry(env)]),
                    }
                }
                if !env.read_only() && env.eff_cap("eff.vacuum") {
                    destructive.push(
                        MenuEntry::new(
                            "contextMenu.vacuumTable",
                            IconName::Activity,
                            MenuAction::Object(ObjectAction::Vacuum),
                        )
                        .destructive(),
                    );
                }
                let auto_increment = env.batch_auto_increment_count();
                if (env.raw_cap("raw.mysqlAutoIncrement") && mysql_profile_is_native(env.config)) || auto_increment > 1
                {
                    let entry = if auto_increment > 1 {
                        MenuEntry::args(
                            "contextMenu.batchMysqlAutoIncrement",
                            vec![("count", auto_increment.to_string())],
                            IconName::Gauge,
                            MenuAction::Object(ObjectAction::BatchAutoIncrement),
                        )
                    } else {
                        MenuEntry::new(
                            "contextMenu.mysqlAutoIncrement",
                            IconName::Gauge,
                            MenuAction::Object(ObjectAction::AutoIncrement),
                        )
                    };
                    items.push(entry);
                }
                if env.eff_cap("eff.truncate") {
                    let count = env.batch_truncate_count();
                    let action = env.truncate_action(ObjectAction::Truncate);
                    let entry = if count > 1 {
                        MenuEntry::args(
                            "contextMenu.batchTruncate",
                            vec![("count", count.to_string())],
                            IconName::Scissors,
                            action,
                        )
                    } else {
                        MenuEntry::new("contextMenu.truncateTable", IconName::Scissors, action)
                    };
                    destructive.push(entry.destructive());
                }
                let empty_count = env.batch_table_targets().len();
                let empty_action = env.empty_action(ObjectAction::Empty);
                destructive.push(
                    if empty_count > 1 {
                        MenuEntry::args(
                            "contextMenu.batchEmpty",
                            vec![("count", empty_count.to_string())],
                            IconName::Eraser,
                            empty_action,
                        )
                    } else {
                        MenuEntry::new("contextMenu.emptyTable", IconName::Eraser, empty_action)
                    }
                    .destructive(),
                );
                destructive.push(
                    MenuEntry::new("contextMenu.dropTable", IconName::Trash2, env.drop_action(ObjectAction::DropTable))
                        .with_label(env.drop_label("contextMenu.dropTable"))
                        .shortcut(SHORTCUT_DELETE)
                        .destructive(),
                );
            }
            if !destructive.is_empty() {
                items.push(MenuEntry::sep());
                items.push(more_actions(destructive));
            }
            items.push(MenuEntry::sep());
            items.push(refresh_entry());
            true
        }
        "column" => {
            items.push(copy_name_plain(env));
            let mut column_actions = Vec::new();
            if env.can_edit_structure() {
                column_actions.push(MenuEntry::new(
                    "contextMenu.editColumn",
                    IconName::PencilRuler,
                    MenuAction::Object(ObjectAction::EditStructure),
                ));
            }
            if env.has_database() && node.table_name.is_some() && env.eff_cap("eff.fieldLineage") {
                column_actions.push(MenuEntry::new("lineage.open", IconName::Network, MenuAction::OpenFieldLineage));
            }
            if !column_actions.is_empty() {
                items.push(MenuEntry::sep());
                items.extend(column_actions);
            }
            if env.can_drop_child() {
                items.push(MenuEntry::sep());
                items.push(drop_child_entry(env));
            }
            true
        }
        "index" | "fkey" | "trigger" if env.kind() != "trigger" || node.table_name.is_some() => {
            items.push(if env.kind() == "trigger" { copy_name_entry(env) } else { copy_name_plain(env) });
            if env.eff_cap(&format!("eff.dependencies:{}", env.kind())) {
                items.push(MenuEntry::later("contextMenu.viewDependencies", IconName::Network, "p4:dependencies"));
            }
            if env.kind() == "index" && env.can_edit_structure() {
                items.push(MenuEntry::sep());
                items.push(MenuEntry::new(
                    "contextMenu.editIndex",
                    IconName::PencilRuler,
                    MenuAction::Object(ObjectAction::EditStructure),
                ));
            }
            if env.kind() == "index" && env.can_drop_mongo_index(node) {
                items.push(MenuEntry::sep());
                // The MongoDB index drop is P5 (owner ruling Q1, R14).
                items.push(
                    MenuEntry::later("contextMenu.dropIndex", IconName::Trash2, "p5:mongo-indexes")
                        .with_label(env.drop_label("contextMenu.dropIndex"))
                        .shortcut(SHORTCUT_DELETE)
                        .destructive(),
                );
            } else if env.can_drop_child() {
                items.push(MenuEntry::sep());
                items.push(drop_child_entry(env));
            }
            true
        }
        "procedure" | "function" => {
            let member = env.is_pkg_member();
            if env.kind() == "procedure" && !member {
                items.push(MenuEntry::later("contextMenu.executeProcedure", IconName::Play, "p3:execute-procedure"));
            }
            items.push(view_source_entry());
            if !member {
                items.push(MenuEntry::later("diff.title", IconName::ArrowRightLeft, "p4:schema-diff"));
            }
            if !member && env.eff_cap(&format!("eff.dependencies:{}", env.kind())) {
                items.push(MenuEntry::later("contextMenu.viewDependencies", IconName::Network, "p4:dependencies"));
            }
            if env.eff == Some("mysql") {
                items.push(copy_name_entry(env));
            }
            if !member && env.eff_cap(&format!("eff.rename:{}", env.kind())) {
                items.push(
                    MenuEntry::new(
                        "contextMenu.renameObject",
                        IconName::Pencil,
                        MenuAction::Object(ObjectAction::Rename),
                    )
                    .shortcut(SHORTCUT_RENAME),
                );
            }
            items.push(MenuEntry::sep());
            items.push(change_open_mode_entry());
            if !member {
                items.push(MenuEntry::sep());
                let key =
                    if env.kind() == "procedure" { "contextMenu.dropProcedure" } else { "contextMenu.dropFunction" };
                items.push(
                    MenuEntry::new(key, IconName::Trash2, env.drop_action(ObjectAction::DropObject))
                        .with_label(env.drop_label(key))
                        .shortcut(SHORTCUT_DELETE)
                        .destructive(),
                );
            }
            true
        }
        "event" => {
            items.push(MenuEntry::later("contextMenu.editObject", IconName::Pencil, "p3:event"));
            items.push(MenuEntry::later("contextMenu.viewObject", IconName::Eye, "p3:event"));
            items.push(copy_name_plain(env));
            // `deleteMenuAction(requestDropObject)` with the fixed label (RH:6245).
            items.push(
                MenuEntry::new("contextMenu.dropObject", IconName::Trash2, env.drop_action(ObjectAction::DropObject))
                    .shortcut(SHORTCUT_DELETE)
                    .destructive(),
            );
            items.push(refresh_entry());
            true
        }
        "sequence" => {
            items.push(view_source_entry());
            items.push(copy_name_plain(env));
            items.push(change_open_mode_entry());
            true
        }
        "job" => {
            items.push(view_source_entry());
            items.push(copy_name_plain(env));
            if env.eff == Some("xugu") {
                items.push(MenuEntry::sep());
                items.push(MenuEntry::later("xuguSchedulerJob.enable", IconName::Play, "lite:xugu"));
                items.push(MenuEntry::later("xuguSchedulerJob.disable", IconName::Wrench, "lite:xugu"));
                items.push(MenuEntry::later("xuguSchedulerJob.run", IconName::Play, "lite:xugu"));
                items.push(MenuEntry::sep());
                items.push(MenuEntry::later("xuguSchedulerJob.drop", IconName::Trash2, "lite:xugu").destructive());
            }
            items.push(MenuEntry::sep());
            items.push(refresh_entry());
            true
        }
        "trigger" | "package" | "package-body" => {
            items.push(view_source_entry());
            if env.eff_cap(&format!("eff.dependencies:{}", env.kind())) {
                items.push(MenuEntry::later("contextMenu.viewDependencies", IconName::Network, "p4:dependencies"));
            }
            items.push(if env.kind() == "trigger" { copy_name_entry(env) } else { copy_name_plain(env) });
            items.push(change_open_mode_entry());
            true
        }
        "type" | "type-body" => {
            if env.eff_cap("eff.typeObjectSource") {
                items.push(view_source_entry());
                items.push(copy_name_plain(env));
                items.push(change_open_mode_entry());
                return true;
            }
            if custom_type_details(env.eff) {
                items.push(MenuEntry::later("contextMenu.copyDdl", IconName::Copy, "p3:custom-type-ddl"));
                items.push(MenuEntry::sep());
            }
            items.push(copy_name_plain(env));
            true
        }
        _ => false,
    }
}

/// The Drop Column / Index / Foreign Key / Trigger entry (`dropTableChildObjectMenuLabel`).
fn drop_child_entry(env: &Env) -> MenuEntry {
    let key = match env.kind() {
        "column" => "contextMenu.dropColumn",
        "index" => "contextMenu.dropIndex",
        "fkey" => "contextMenu.dropForeignKey",
        "trigger" => "contextMenu.dropTrigger",
        _ => "contextMenu.dropObject",
    };
    MenuEntry::new(key, IconName::Trash2, env.drop_action(ObjectAction::DropTableChild))
        .with_label(env.drop_label(key))
        .shortcut(SHORTCUT_DELETE)
        .destructive()
}

// ---------------------------------------------------------------------------------- object folders

fn group_menu(env: &Env, items: &mut Vec<MenuEntry>) -> bool {
    let node = env.node;
    if !is_group_label(&node.node_type) {
        return false;
    }
    let kind = env.kind();
    let mysql_template = (mysql_template_ok(env) && node.database.is_some())
        .then(|| match kind {
            "group-procedures" => Some("contextMenu.createProcedure"),
            "group-functions" => Some("contextMenu.createFunction"),
            "group-triggers" => Some("contextMenu.createTrigger"),
            _ => None,
        })
        .flatten();
    let mongo_index_actions = env.can_manage_mongo_indexes_group();
    let has_group_action = (kind == "group-tables" && env.can_create_table())
        || (kind == "group-views" && node.connection_id.is_some() && env.has_database())
        || mysql_template.is_some()
        || mongo_index_actions;
    let can_load_all =
        matches!(kind, "group-tables" | "group-dolt-system-tables" | "group-views" | "group-materialized-views");
    if kind == "group-tables" && env.can_create_table() {
        items.push(create_table_entry());
        if env.can_import() {
            items.push(MenuEntry::new("contextMenu.importData", IconName::Upload, MenuAction::OpenTableImport));
        }
        if env.ctx.table_paste.can_paste || env.ctx.table_paste.can_transfer {
            items.push(paste_table_entry(env));
        }
    }
    if kind == "group-views" && node.connection_id.is_some() && env.has_database() {
        items.push(MenuEntry::later("contextMenu.createView", IconName::Plus, "p3:create-view"));
    }
    if kind == "group-events" && node.connection_id.is_some() && env.has_database() {
        items.push(MenuEntry::later("contextMenu.createEvent", IconName::Plus, "p3:event"));
    }
    if let Some(key) = mysql_template {
        items.push(MenuEntry::later(key, IconName::Plus, "p3:mysql-object-template"));
    }
    if mongo_index_actions {
        items.push(MenuEntry::later("contextMenu.createMongoIndex", IconName::Plus, "p5:mongo-indexes"));
        items.push(MenuEntry::sep());
        items.push(MenuEntry::later("contextMenu.dropAllIndexes", IconName::Trash2, "p5:mongo-indexes").destructive());
    }
    if has_group_action {
        items.push(MenuEntry::sep());
    }
    if kind == "group-extensions" {
        items.push(MenuEntry::later("contextMenu.manageExtension", IconName::Plus, "p3:extensions"));
        items.push(MenuEntry::sep());
    }
    if can_load_all {
        let loading = node.is_loading == Some(true) || env.ctx.state.loading.contains(&node.id);
        items.push(
            MenuEntry::new("contextMenu.expandAll", IconName::ChevronsDown, MenuAction::ExpandAll).disabled_if(loading),
        );
    }
    let parent_package = node.extra.get("parentType").and_then(|v| v.as_str()) == Some("package");
    if !parent_package
        && matches!(
            kind,
            "group-tables" | "group-views" | "group-materialized-views" | "group-procedures" | "group-functions"
        )
    {
        items.push(MenuEntry::new("contextMenu.tableNameFilters", IconName::ListFilter, MenuAction::TableNameFilters));
    }
    if kind != "group-partitions" {
        items.push(refresh_entry());
    }
    true
}

/// `supportsMysqlObjectTemplates` (mysqlObjectTemplates.ts:20-24).
fn mysql_template_ok(env: &Env) -> bool {
    env.config.is_some_and(|config| {
        config.db_type.as_str() == "mysql"
            && config
                .driver_profile
                .as_deref()
                .map(|p| p.trim().to_lowercase())
                .is_none_or(|p| p.is_empty() || p == "mysql" || p == "custom_mysql")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidebar::layout::{ConnectionGroup, OrderEntry};

    fn config(db_type: &str) -> ConnectionConfig {
        serde_json::from_value(serde_json::json!({
            "id": "c1", "name": "Conn", "db_type": db_type, "host": "db.example.com", "port": 1,
            "username": "root", "password": "", "database": null
        }))
        .unwrap()
    }

    fn node(id: &str, node_type: &str) -> TreeNode {
        let mut node = TreeNode::new(id, id.rsplit(':').next().unwrap(), NodeType::parse(node_type));
        node.connection_id = Some("c1".into());
        node
    }

    fn db_node(id: &str, node_type: &str) -> TreeNode {
        let mut node = node(id, node_type);
        node.database = Some("db".into());
        node
    }

    struct Fixture {
        state: TreeState,
        layout: SidebarLayout,
        shortcuts: ShortcutLabels,
        table_paste: TablePasteMenu,
    }

    impl Fixture {
        fn new() -> Fixture {
            Fixture {
                state: TreeState::default(),
                layout: SidebarLayout::default(),
                shortcuts: ShortcutLabels::default(),
                table_paste: TablePasteMenu::default(),
            }
        }

        fn menu(&self, node: &TreeNode, config: Option<&ConnectionConfig>, selection: &[TreeNode]) -> Vec<MenuEntry> {
            self.menu_with(node, config, selection, false, false)
        }

        fn menu_with(
            &self,
            node: &TreeNode,
            config: Option<&ConnectionConfig>,
            selection: &[TreeNode],
            pinned: bool,
            clipboard: bool,
        ) -> Vec<MenuEntry> {
            menu_for(&MenuContext {
                node,
                config,
                state: &self.state,
                layout: &self.layout,
                selection,
                pinned,
                shortcuts: &self.shortcuts,
                clipboard,
                table_paste: self.table_paste,
            })
        }
    }

    /// `key`, `key!` for a disabled entry, `-` for a separator; a submenu lists its children in `[..]`.
    fn describe(entries: &[MenuEntry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| {
                if entry.separator {
                    return "-".to_string();
                }
                let mut text = entry.key.text_key().to_string();
                if !entry.enabled {
                    text.push('!');
                }
                if !entry.children.is_empty() {
                    text.push_str(&format!("[{}]", describe(&entry.children).join(",")));
                }
                text
            })
            .collect()
    }

    fn keys(entries: &[MenuEntry]) -> String {
        describe(entries).join(" | ")
    }

    // RH:5402-5576 for a disconnected PostgreSQL connection with no groups.
    #[test]
    fn connection_menu_matches_vue_disconnected_postgres() {
        let fixture = Fixture::new();
        let config = config("postgres");
        let node = node("c1", "connection");
        let menu = fixture.menu(&node, Some(&config), &[node.clone()]);
        // pin is not offered for connections (`pinnableTypes`); newQuery/addToAi (supportsQueryActions),
        // the database browser, sql history, process list + server dashboard (postgres), sql file, export all, backups,
        // create database; no groups and the connection is ungrouped, so "Move to New Group".
        assert_eq!(
            keys(&menu),
            "contextMenu.openConnection | - | contextMenu.copyName | contextMenu.copyConnectionInfo[contextMenu.copyConnectionUrl,contextMenu.copyJdbcUrl,contextMenu.copyHostPort,contextMenu.copyDsn,contextMenu.copyPsqlCommand] | - | \
             contextMenu.newQuery | contextMenu.addToAi | contextMenu.openDatabaseBrowser | contextMenu.sqlHistory[contextMenu.noSqlHistory!] | contextMenu.userAdmin | \
             contextMenu.processList | contextMenu.serverDashboard | sqlFile.title | contextMenu.exportAllDatabases | databaseBackup.title | contextMenu.createDatabase | - | \
             connectionGroup.moveToNewGroup | contextMenu.refreshChildren | contextMenu.configureVisibleObjects | contextMenu.editConnection | \
             contextMenu.duplicateConnection | - | contextMenu.deleteConnection"
        );
        let last = menu.last().unwrap();
        assert!(last.destructive);
        assert_eq!(last.shortcut.as_deref(), Some("Delete"));
        assert_eq!(
            menu.iter().find(|e| e.key.text_key() == "contextMenu.editConnection").unwrap().shortcut.as_deref(),
            Some("Mod+E")
        );
    }

    /// `canCopyFinalProxyPort`: a connection with an enabled transport layer gets the live entry.
    #[test]
    fn copy_final_proxy_port_is_enabled_with_a_transport_layer() {
        let fixture = Fixture::new();
        let node = node("c1", "connection");
        let plain = config("postgres");
        let find =
            |menu: &[MenuEntry]| menu.iter().find(|e| e.key.text_key() == "contextMenu.copyFinalProxyPort").cloned();
        assert!(find(&fixture.menu(&node, Some(&plain), &[node.clone()])).is_none());
        let mut tunneled = plain.clone();
        tunneled.transport_layers = serde_json::from_value(serde_json::json!([
            { "type": "ssh", "id": "hop", "host": "jump.example.com", "enabled": true }
        ]))
        .unwrap();
        let entry = find(&fixture.menu(&node, Some(&tunneled), &[node.clone()])).expect("entry");
        assert_eq!(entry.action, MenuAction::CopyFinalProxyPort);
        assert!(entry.is_enabled());
    }

    #[test]
    fn connection_menu_matches_vue_connected_postgres() {
        let mut fixture = Fixture::new();
        fixture.state.connected.insert("c1".into());
        let mut config = config("postgres");
        config.save_password = false;
        let node = node("c1", "connection");
        let menu = fixture.menu(&node, Some(&config), &[node.clone()]);
        let described = describe(&menu);
        // RH:5408-5418: Close Connection, then Disconnect and Forget when save_password is off.
        assert_eq!(&described[..3], ["contextMenu.closeConnection", "connection.disconnectAndForgetPassword", "-"]);
        assert_eq!(menu[0].action, MenuAction::Disconnect);
        assert_eq!(menu[1].action, MenuAction::DisconnectAndForget);
        // With the password saved the second entry is absent.
        let saved = self::config("postgres");
        let described = describe(&fixture.menu(&node, Some(&saved), &[node.clone()]));
        assert_eq!(&described[..2], ["contextMenu.closeConnection", "-"]);
    }

    #[test]
    fn connection_menu_matches_vue_connecting_mysql() {
        let mut fixture = Fixture::new();
        fixture.state.connecting.insert("c1".into());
        let config = config("mysql");
        let node = node("c1", "connection");
        let menu = fixture.menu(&node, Some(&config), &[node.clone()]);
        // RH:5406: while connecting only "Cancel Connecting" replaces open/close.
        assert_eq!(menu[0].key, MenuLabel::Key("connection.cancelConnecting"));
        assert_eq!(menu[0].action, MenuAction::CancelConnecting);
        assert_eq!(menu[0].icon, Some(IconName::X));
        let described = describe(&menu);
        assert!(!described.contains(&"contextMenu.openConnection".to_string()));
        assert!(!described.iter().any(|k| k.starts_with("contextMenu.closeConnection")));
        // MySQL has a server dashboard and a process list, a scheduled backup and auto-increment is table level.
        assert!(described.contains(&"contextMenu.processList".to_string()));
        assert!(described.contains(&"contextMenu.serverDashboard".to_string()));
        assert!(described.contains(&"databaseBackup.title".to_string()));
    }

    #[test]
    fn connection_menu_matches_vue_connected_sqlite_with_file() {
        let mut fixture = Fixture::new();
        fixture.state.connected.insert("c1".into());
        let mut config = config("sqlite");
        config.host = "/data/app.db".into();
        let node = node("c1", "connection");
        let described = describe(&fixture.menu(&node, Some(&config), &[node.clone()]));
        // No URL copy for a local file (RH connectionUrlCopyMenuItem), Attach (sqlite attach target),
        // Reveal Database File and Backup (sqlite with a file), no restore without SSH.
        assert!(!described.iter().any(|k| k.starts_with("contextMenu.copyConnectionInfo")));
        let from = described.iter().position(|k| k == "contextMenu.refreshChildren").unwrap();
        assert_eq!(
            &described[from..],
            [
                "contextMenu.refreshChildren",
                "contextMenu.configureVisibleObjects",
                "contextMenu.editConnection",
                "contextMenu.revealDatabaseFile",
                "contextMenu.backupSqliteDatabase",
                "contextMenu.duplicateConnection",
                "-",
                "contextMenu.deleteConnection"
            ]
        );
        assert!(described.contains(&"contextMenu.attachSqliteDatabase".to_string()));
        assert!(described.contains(&"contextMenu.sqlHistory[contextMenu.noSqlHistory!]".to_string()));
    }

    #[test]
    fn connection_menu_matches_vue_connected_sqlserver() {
        let mut fixture = Fixture::new();
        fixture.state.connected.insert("c1".into());
        let config = config("sqlserver");
        let node = node("c1", "connection");
        let described = describe(&fixture.menu(&node, Some(&config), &[node.clone()]));
        // RH:5455: SQL Server Trace follows the optional user admin / process list.
        let trace = described.iter().position(|k| k == "contextMenu.sqlServerTrace").expect("trace entry");
        let history = described.iter().position(|k| k.starts_with("contextMenu.sqlHistory")).unwrap();
        assert!(trace > history);
        assert_eq!(described[trace + 1], "sqlFile.title");
        assert!(!described.contains(&"contextMenu.processList".to_string()));
    }

    #[test]
    fn connection_menu_matches_vue_with_groups() {
        let mut fixture = Fixture::new();
        fixture.layout = SidebarLayout::new(
            vec![ConnectionGroup::new("g1", "Prod", false), ConnectionGroup::new("g2", "EU", false)],
            vec![OrderEntry::Group {
                id: "g1".into(),
                children: vec![OrderEntry::Group {
                    id: "g2".into(),
                    children: vec![OrderEntry::Connection { id: "c1".into() }],
                }],
            }],
        );
        let config = config("mysql");
        let node = node("c1", "connection");
        let menu = fixture.menu(&node, Some(&config), &[node.clone()]);
        let move_menu = menu.iter().find(|e| e.key.text_key() == "connectionGroup.moveToGroup").expect("Move to Group");
        // RH:5499-5513: groups indented by depth with FolderOpen, the current group disabled, then
        // Ungrouped (c1 is grouped), a separator, New Group.
        assert_eq!(
            describe(&move_menu.children),
            ["Prod", "EU!", "-", "connectionGroup.ungrouped", "-", "connectionGroup.newGroup"]
        );
        assert_eq!(move_menu.children[0].indent, 0);
        assert_eq!(move_menu.children[1].indent, 1);
        assert_eq!(move_menu.children[1].title.as_deref(), Some("Prod / EU"));
        assert_eq!(move_menu.children[0].icon, Some(IconName::FolderOpen));
        assert_eq!(move_menu.children[2].separator, true);
        assert_eq!(move_menu.children[5].icon, Some(IconName::FolderPlus));
        assert_eq!(move_menu.children[1].action, MenuAction::MoveToGroup(Some("g2".into())));
        // An ungrouped connection with groups available: no "Ungrouped" entry.
        let mut ungrouped = Fixture::new();
        ungrouped.layout = SidebarLayout::new(
            vec![ConnectionGroup::new("g1", "Prod", false)],
            vec![OrderEntry::Group { id: "g1".into(), children: vec![] }, OrderEntry::Connection { id: "c1".into() }],
        );
        let menu = ungrouped.menu(&node, Some(&config), &[node.clone()]);
        let move_menu = menu.iter().find(|e| e.key.text_key() == "connectionGroup.moveToGroup").unwrap();
        assert_eq!(describe(&move_menu.children), ["Prod", "-", "connectionGroup.newGroup"]);
    }

    #[test]
    fn connection_menu_batch_labels() {
        let fixture = Fixture::new();
        let config = config("postgres");
        let a = node("c1", "connection");
        let mut b = node("c2", "connection");
        b.connection_id = Some("c2".into());
        let menu = fixture.menu(&a, Some(&config), &[a.clone(), b.clone()]);
        let delete = menu.last().unwrap();
        assert_eq!(
            delete.key,
            MenuLabel::KeyArgs("contextMenu.deleteSelectedConnections", vec![("count", "2".into())])
        );
        let duplicate = menu.iter().find(|e| e.action == MenuAction::DuplicateConnection).unwrap();
        assert_eq!(
            duplicate.key,
            MenuLabel::KeyArgs("contextMenu.duplicateSelectedConnections", vec![("count", "2".into())])
        );
    }

    #[test]
    fn group_menu_matches_vue() {
        let mut fixture = Fixture::new();
        fixture.layout = SidebarLayout::new(
            vec![ConnectionGroup::new("g1", "Prod", false)],
            vec![OrderEntry::Group { id: "g1".into(), children: vec![OrderEntry::Connection { id: "c1".into() }] }],
        );
        let group = TreeNode::new("g1", "Prod", NodeType::ConnectionGroup);
        // RH:5579-5605, the disconnect entry disabled with nothing connected. `connection-group` is pinnable
        // but not in `hasTypeMenu`, so the pin entry has no separator after it (RH:6436-6444; the plan's
        // "pin, separator" is wrong: Vue wins).
        let menu = fixture.menu(&group, None, &[group.clone()]);
        assert_eq!(
            keys(&menu),
            "contextMenu.pin | contextMenu.copyName | - | toolbar.newConnection | connectionGroup.newGroup | connectionGroup.closeConnections! | - | connectionGroup.renameGroup | - | connectionGroup.deleteGroup"
        );
        assert_eq!(menu[5].key, MenuLabel::KeyArgs("connectionGroup.closeConnections", vec![("count", "0".into())]));
        assert_eq!(menu[7].shortcut.as_deref(), Some("F2"));
        assert!(menu[9].destructive);
        // One connected connection in the group enables it and counts it.
        fixture.state.connected.insert("c1".into());
        let menu = fixture.menu(&group, None, &[group.clone()]);
        assert!(menu[5].enabled);
        assert_eq!(menu[5].key, MenuLabel::KeyArgs("connectionGroup.closeConnections", vec![("count", "1".into())]));
        // Two selected groups: the plural delete label.
        let other = TreeNode::new("g2", "EU", NodeType::ConnectionGroup);
        let menu = fixture.menu(&group, None, &[group.clone(), other]);
        assert_eq!(
            menu[9].key,
            MenuLabel::KeyArgs("connectionGroup.deleteSelectedGroups", vec![("count", "2".into())])
        );
    }

    // RH:5610-5757 for a MySQL database (the Name / Full Path submenu).
    #[test]
    fn database_menu_matches_vue_mysql() {
        let mut fixture = Fixture::new();
        fixture.state.connected.insert("c1".into());
        fixture.state.loaded.insert("c1:db".into());
        let config = config("mysql");
        let node = db_node("c1:db", "database");
        let menu = fixture.menu(&node, Some(&config), &[node.clone()]);
        // The close entry is unshifted before the pin entry (RH:5640-5641).
        assert_eq!(
            keys(&menu),
            "contextMenu.closeDatabaseConnection | - | contextMenu.pin | - | contextMenu.copyName[contextMenu.name,contextMenu.fullPath] | \
             contextMenu.copyConnectionInfo[contextMenu.copyConnectionUrl,contextMenu.copyJdbcUrl,contextMenu.copyHostPort] | - | contextMenu.openObjectBrowser | contextMenu.newQuery | contextMenu.addToAi | \
             contextMenu.sqlHistory[contextMenu.noSqlHistory!] | contextMenu.setDefaultDatabase | contextMenu.editDatabaseProperties | contextMenu.createTable | \
             contextMenu.importData | sqlFile.title | diagram.open | docs.title | databaseSearch.open | contextMenu.refreshChildren | - | transfer.dataTransfer | diff.title | \
             dataCompare.title | contextMenu.exportDatabase | - | common.more[contextMenu.dropDatabase]"
        );
        let more = menu.last().unwrap();
        assert!(more.destructive && more.children[0].destructive);
    }

    #[test]
    fn database_menu_matches_vue_default_and_unloaded() {
        let fixture = Fixture::new();
        let mut config = config("postgres");
        config.database = Some("db".into());
        let node = db_node("c1:db", "database");
        let menu = fixture.menu(&node, Some(&config), &[node.clone()]);
        let described = describe(&menu);
        // Not loaded: no close entry; default database: Clear Default Database; plain Copy Name with Mod+C.
        assert_eq!(described[0], "contextMenu.pin");
        assert!(described.contains(&"contextMenu.clearDefaultDatabase".to_string()));
        let copy = menu.iter().find(|e| e.key.text_key() == "contextMenu.copyName").unwrap();
        assert_eq!(copy.shortcut.as_deref(), Some("Mod+C"));
        assert!(described.contains(&"contextMenu.createSchema".to_string()));
        assert!(described.contains(&"visibleSchemas.title".to_string()));
        // Pinned rows say Unpin.
        let pinned = fixture.menu_with(&node, Some(&config), &[node.clone()], true, false);
        assert_eq!(pinned[0].key, MenuLabel::Key("contextMenu.unpin"));
    }

    #[test]
    fn database_menu_matches_vue_sqlserver_and_sqlite() {
        let fixture = Fixture::new();
        let sqlserver = config("sqlserver");
        let node = db_node("c1:db", "database");
        let described = describe(&fixture.menu(&node, Some(&sqlserver), &[node.clone()]));
        assert!(described.contains(&"contextMenu.openObjectBrowser".to_string()));
        assert!(described.contains(&"contextMenu.createSchema".to_string()));
        let sqlite = config("sqlite");
        let described = describe(&fixture.menu(&node, Some(&sqlite), &[node.clone()]));
        // SQLite: no schemas, no database drop (no `databaseCreate`), no default database change beyond the entry.
        assert!(!described.contains(&"contextMenu.createSchema".to_string()));
        assert!(!described.iter().any(|k| k.starts_with("common.more")));
        assert!(described.contains(&"contextMenu.setDefaultDatabase".to_string()));
    }

    #[test]
    fn schema_menu_matches_vue_postgres() {
        let fixture = Fixture::new();
        let config = config("postgres");
        let mut node = db_node("c1:db:public", "schema");
        node.schema = Some("public".into());
        let menu = fixture.menu(&node, Some(&config), &[node.clone()]);
        assert_eq!(
            keys(&menu),
            "contextMenu.pin | - | contextMenu.copyName | contextMenu.copyConnectionInfo[contextMenu.copyConnectionUrl,contextMenu.copyJdbcUrl,contextMenu.copyHostPort,contextMenu.copyDsn,contextMenu.copyPsqlCommand] | - | contextMenu.openObjectBrowser | \
             contextMenu.newQuery | contextMenu.sqlHistory[contextMenu.noSqlHistory!] | contextMenu.setDefaultSchema | contextMenu.createTable | contextMenu.importData | \
             contextMenu.editSchemaComment | sqlFile.title | diagram.open | docs.title | databaseSearch.open | contextMenu.refreshChildren | - | transfer.dataTransfer | diff.title | dataCompare.title | contextMenu.exportDatabase | - | contextMenu.dropSchema"
        );
        assert!(menu.last().unwrap().destructive);
        let mut default = config.clone();
        default.default_schema = Some("public".into());
        let described = describe(&fixture.menu(&node, Some(&default), &[node.clone()]));
        assert!(described.contains(&"contextMenu.clearDefaultSchema".to_string()));
    }

    #[test]
    fn folder_menu_matches_vue() {
        let fixture = Fixture::new();
        let config = config("mysql");
        // Tables: Create Table, Import (Upload icon), separator, Expand All, Filters, Refresh (RH:6341-6401);
        // folders are not pinnable.
        let tables = db_node("c1:db:__tables", "group-tables");
        let menu = fixture.menu(&tables, Some(&config), &[tables.clone()]);
        assert_eq!(
            keys(&menu),
            "contextMenu.createTable | contextMenu.importData | - | contextMenu.expandAll | contextMenu.tableNameFilters | contextMenu.refreshChildren"
        );
        assert_eq!(menu[1].icon, Some(IconName::Upload));
        // A table copied from this database adds Paste Table (`canPasteTreeClipboardToCurrentNode`).
        let mut pasting = Fixture::new();
        pasting.table_paste = TablePasteMenu { state: None, can_paste: true, can_transfer: false };
        let pasted = pasting.menu(&tables, Some(&config), &[tables.clone()]);
        assert!(describe(&pasted).contains(&"contextMenu.pasteTable".to_string()));
        // Expand All is disabled while the folder loads.
        let mut loading = tables.clone();
        loading.is_loading = Some(true);
        let menu = fixture.menu(&loading, Some(&config), &[loading.clone()]);
        assert!(!menu.iter().find(|e| e.action == MenuAction::ExpandAll).unwrap().enabled);
        // Views: Create View, separator, Expand All, Filters, Refresh.
        let views = db_node("c1:db:__views", "group-views");
        assert_eq!(
            keys(&fixture.menu(&views, Some(&config), &[views.clone()])),
            "contextMenu.createView | - | contextMenu.expandAll | contextMenu.tableNameFilters | contextMenu.refreshChildren"
        );
        // Procedures: the MySQL template, separator, Filters, Refresh.
        let procedures = db_node("c1:db:__procedures", "group-procedures");
        assert_eq!(
            keys(&fixture.menu(&procedures, Some(&config), &[procedures.clone()])),
            "contextMenu.createProcedure | - | contextMenu.tableNameFilters | contextMenu.refreshChildren"
        );
        // Partitions: no Refresh; the pin entry is not offered for folders either.
        let partitions = db_node("c1:db:t:__partitions", "group-partitions");
        let menu = fixture.menu(&partitions, Some(&config), &[partitions.clone()]);
        assert!(menu.is_empty() || !describe(&menu).contains(&"contextMenu.refreshChildren".to_string()));
    }

    #[test]
    fn table_menu_matches_vue_mysql() {
        let fixture = Fixture::new();
        let config = config("mysql");
        let mut table = db_node("c1:db:users", "table");
        table.table_name = Some("users".into());
        let menu = fixture.menu(&table, Some(&config), &[table.clone()]);
        assert_eq!(
            keys(&menu),
            "contextMenu.pin | - | contextMenu.copyName[contextMenu.name,contextMenu.fullPath] | contextMenu.newQuery | contextMenu.addToAi | - | contextMenu.viewData | \
             contextMenu.openInNewDataTab | contextMenu.viewDdl | contextMenu.editStructure | contextMenu.renameObject | \
             contextMenu.generateSql[SELECT,INSERT,UPDATE,DELETE,DDL] | contextMenu.sqlHistory[contextMenu.noSqlHistory!] | diagram.open | contextMenu.importData | dataCompare.title | - | \
             contextMenu.exportData[CSV,JSON,SQL INSERT,XLSX] | contextMenu.exportDatabase | contextMenu.exportStructure | \
             contextMenu.copyStructureAs[contextMenu.copyStructureAsTsv,contextMenu.copyStructureAsMarkdown] | - | contextMenu.duplicateStructure | contextMenu.copyTable | \
             contextMenu.mysqlAutoIncrement | - | common.more[contextMenu.truncateTable,contextMenu.emptyTable,contextMenu.dropTable] | - | contextMenu.refreshChildren"
        );
        let open_new = menu.iter().find(|e| e.key.text_key() == "contextMenu.openInNewDataTab").unwrap();
        assert_eq!(open_new.shortcut.as_deref(), Some("Alt"));
        let more = menu.iter().find(|e| e.key.text_key() == "common.more").unwrap();
        assert!(more.destructive && more.children.iter().all(|c| c.destructive));
        assert_eq!(more.children[2].shortcut.as_deref(), Some("Delete"));
        assert_eq!(menu.iter().find(|e| e.action == MenuAction::CopySelection).unwrap().enabled, true);
    }

    #[test]
    fn table_menu_matches_vue_postgres_and_sqlite() {
        let fixture = Fixture::new();
        let mut table = db_node("c1:db:users", "table");
        table.table_name = Some("users".into());
        let postgres = config("postgres");
        let described = describe(&fixture.menu(&table, Some(&postgres), &[table.clone()]));
        // PostgreSQL: a plain Copy Name, Vacuum + Truncate + Empty + Drop in the destructive group, no auto-increment.
        assert!(described.contains(&"contextMenu.copyName".to_string()));
        assert!(described.contains(&"common.more[contextMenu.vacuumTable,contextMenu.truncateTable,contextMenu.emptyTable,contextMenu.dropTable]".to_string()));
        assert!(!described.contains(&"contextMenu.mysqlAutoIncrement".to_string()));
        let sqlite = config("sqlite");
        let described = describe(&fixture.menu(&table, Some(&sqlite), &[table.clone()]));
        // SQLite has no TRUNCATE.
        assert!(described.contains(&"common.more[contextMenu.emptyTable,contextMenu.dropTable]".to_string()));
    }

    #[test]
    fn view_menu_matches_vue_postgres() {
        let fixture = Fixture::new();
        let config = config("postgres");
        let view = db_node("c1:db:v", "view");
        let menu = fixture.menu(&view, Some(&config), &[view.clone()]);
        assert_eq!(
            keys(&menu),
            "contextMenu.pin | - | contextMenu.copyName | contextMenu.newQuery | - | contextMenu.viewData | contextMenu.openInNewDataTab | contextMenu.editView | \
             contextMenu.viewSource | contextMenu.viewDdl | contextMenu.changeOpenMode | contextMenu.renameObject | contextMenu.generateSql[SELECT,DDL] | \
             contextMenu.sqlHistory[contextMenu.noSqlHistory!] | diagram.open | - | contextMenu.exportData[CSV,JSON,SQL INSERT,XLSX] | contextMenu.exportDatabase | \
             contextMenu.exportStructure | contextMenu.copyStructureAs[contextMenu.copyStructureAsTsv,contextMenu.copyStructureAsMarkdown] | - | common.more[contextMenu.dropView] | - | \
             contextMenu.refreshChildren"
        );
    }

    #[test]
    fn column_index_fkey_trigger_menus_match_vue() {
        let fixture = Fixture::new();
        let config = config("mysql");
        let mut column = db_node("c1:db:users:id", "column");
        column.table_name = Some("users".into());
        column.label = "id (int)".into();
        // RH:6132-6158: Copy Name, then Edit Column and Field Lineage after a separator, then Drop Column.
        assert_eq!(
            keys(&fixture.menu(&column, Some(&config), &[column.clone()])),
            "contextMenu.copyName | - | contextMenu.editColumn | lineage.open | - | contextMenu.dropColumn"
        );
        let mut index = db_node("c1:db:users:idx", "index");
        index.table_name = Some("users".into());
        index.label = "idx (a)".into();
        assert_eq!(
            keys(&fixture.menu(&index, Some(&config), &[index.clone()])),
            "contextMenu.copyName | - | contextMenu.editIndex | - | contextMenu.dropIndex"
        );
        let mut fkey = db_node("c1:db:users:fk", "fkey");
        fkey.table_name = Some("users".into());
        assert_eq!(
            keys(&fixture.menu(&fkey, Some(&config), &[fkey.clone()])),
            "contextMenu.copyName | - | contextMenu.dropForeignKey"
        );
        let mut trigger = db_node("c1:db:users:trg", "trigger");
        trigger.table_name = Some("users".into());
        trigger.label = "trg (BEFORE INSERT)".into();
        let described = describe(&fixture.menu(&trigger, Some(&config), &[trigger.clone()]));
        // `copyNameMenuItem` (no display path for a trigger row's mysql path? it is a display path object)
        assert_eq!(described.last().unwrap(), "contextMenu.dropTrigger");
        assert_eq!(described[described.len() - 2], "-");
        // A column of SQLite: no drop column capability (dropColumn false for some types) is data driven.
        let sqlite = self::config("sqlite");
        let described = describe(&fixture.menu(&column, Some(&sqlite), &[column.clone()]));
        assert_eq!(described[0], "contextMenu.copyName");
    }

    #[test]
    fn fallback_menu_is_copy_name() {
        let fixture = Fixture::new();
        // A type with a type menu that no factory handles has no entry in Vue either; the rows with
        // no type menu (constraint, synonym) open nothing.
        let constraint = db_node("c1:db:t:pk", "constraint");
        assert!(fixture.menu(&constraint, Some(&config("mysql")), &[constraint.clone()]).is_empty());
        let extension = db_node("c1:db:ext", "extension");
        assert_eq!(
            keys(&fixture.menu(&extension, Some(&config("postgres")), &[extension.clone()])),
            "extension.viewDetails | - | contextMenu.copyName"
        );
    }

    #[test]
    fn batch_labels_with_multi_select() {
        let fixture = Fixture::new();
        let config = config("mysql");
        let mut a = db_node("c1:db:a", "table");
        a.table_name = Some("a".into());
        let mut b = db_node("c1:db:b", "table");
        b.table_name = Some("b".into());
        let menu = fixture.menu(&a, Some(&config), &[a.clone(), b.clone()]);
        let more = menu.iter().find(|e| e.key.text_key() == "common.more").unwrap();
        // RH:6409-6420: truncate / empty / drop turn into the batch labels with the count.
        assert_eq!(more.children[0].key, MenuLabel::KeyArgs("contextMenu.batchTruncate", vec![("count", "2".into())]));
        assert_eq!(more.children[1].key, MenuLabel::KeyArgs("contextMenu.batchEmpty", vec![("count", "2".into())]));
        assert_eq!(more.children[2].key, MenuLabel::KeyArgs("contextMenu.batchDrop", vec![("count", "2".into())]));
        let auto = menu.iter().find(|e| e.key.text_key() == "contextMenu.batchMysqlAutoIncrement").unwrap();
        assert_eq!(auto.key, MenuLabel::KeyArgs("contextMenu.batchMysqlAutoIncrement", vec![("count", "2".into())]));
        let export = menu.iter().find(|e| e.key.text_key() == "contextMenu.exportDataMultiple").unwrap();
        assert_eq!(export.key, MenuLabel::KeyArgs("contextMenu.exportDataMultiple", vec![("count", "2".into())]));
        // Tables of two databases are not a batch.
        let mut other = b.clone();
        other.database = Some("other".into());
        let menu = fixture.menu(&a, Some(&config), &[a.clone(), other]);
        let more = menu.iter().find(|e| e.key.text_key() == "common.more").unwrap();
        assert_eq!(more.children[2].key, MenuLabel::Key("contextMenu.dropTable"));
        // Indexes of one table: the index wording.
        let mut i1 = db_node("c1:db:t:i1", "index");
        i1.table_name = Some("t".into());
        i1.label = "i1 (a)".into();
        let mut i2 = i1.clone();
        i2.id = "c1:db:t:i2".into();
        i2.label = "i2 (b)".into();
        let menu = fixture.menu(&i1, Some(&config), &[i1.clone(), i2]);
        assert_eq!(
            menu.last().unwrap().key,
            MenuLabel::KeyArgs("contextMenu.batchDropIndexes", vec![("count", "2".into())])
        );
    }

    #[test]
    fn special_menus_match_vue() {
        let fixture = Fixture::new();
        let queries = db_node("c1:db:__queries", "saved-sql-root");
        assert_eq!(keys(&fixture.menu(&queries, Some(&config("sqlite")), &[queries.clone()])), "savedSql.pasteFile!");
        let with_clipboard = fixture.menu_with(&queries, Some(&config("sqlite")), &[queries.clone()], false, true);
        assert!(with_clipboard[0].enabled);
        let file = db_node("c1:db:__queries:f", "saved-sql-file");
        assert_eq!(
            keys(&fixture.menu(&file, Some(&config("sqlite")), &[file.clone()])),
            "savedSql.open | - | savedSql.copyFile | savedSql.pasteFile! | sqlLibrary.exportFile | - | savedSql.renameFile | - | savedSql.deleteFile"
        );
        let user_admin = node("c1:__users", "user-admin");
        assert_eq!(
            keys(&fixture.menu(&user_admin, Some(&config("mysql")), &[user_admin.clone()])),
            "contextMenu.openUserAdmin"
        );
        let redis = db_node("c1:db0", "redis-db");
        assert_eq!(
            keys(&fixture.menu(&redis, Some(&config("redis")), &[redis.clone()])),
            "contextMenu.pin | contextMenu.newQuery | contextMenu.setDefaultDatabase | - | redis.setDatabaseAlias | redis.flushDb"
        );
        let mut collection = db_node("c1:db:coll", "mongo-collection");
        collection.label = "coll".into();
        assert_eq!(
            keys(&fixture.menu(&collection, Some(&config("mongodb")), &[collection.clone()])),
            "contextMenu.pin | contextMenu.copyName | - | contextMenu.viewData | contextMenu.newQuery | contextMenu.manageMongoIndexes | contextMenu.renameObject | \
             contextMenu.cloneCollection | contextMenu.importData | contextMenu.exportData[CSV,NDJSON] | - | contextMenu.dropCollection"
        );
        let mut read_only = config("mongodb");
        read_only.read_only = true;
        assert_eq!(
            keys(&fixture.menu(&collection, Some(&read_only), &[collection.clone()])),
            "contextMenu.pin | contextMenu.copyName | - | contextMenu.viewData | contextMenu.newQuery | contextMenu.importData | contextMenu.exportData[CSV,NDJSON]"
        );
    }

    fn table_in(id: &str, database: &str, schema: &str) -> TreeNode {
        let mut node = db_node(id, "table");
        node.database = Some(database.into());
        node.schema = Some(schema.into());
        node.table_name = Some(node.label.clone());
        node
    }

    /// R11 (`RH:5278`): the batch label counts `table_data_export_targets`.
    #[test]
    fn batch_label_count_follows_data_targets() {
        let fixture = Fixture::new();
        let config = config("postgres");
        let count_of = |menu: &[MenuEntry]| {
            // `contextMenu.exportData` or `contextMenu.exportDataMultiple`; never `exportDatabase`.
            let is_export_data = |key: &str| key == "contextMenu.exportData" || key == "contextMenu.exportDataMultiple";
            menu.iter().find(|entry| is_export_data(entry.key.text_key())).map(|entry| match &entry.key {
                MenuLabel::KeyArgs(_, args) => args[0].1.clone(),
                MenuLabel::Key(key) => key.to_string(),
                other => panic!("{other:?}"),
            })
        };
        let users = table_in("c1:db:public:users", "db", "public");
        let orders = table_in("c1:db:public:orders", "db", "public");
        let sales_users = table_in("c1:db:sales:users", "db", "sales");
        // Two schemas of one database count together (the context has no schema).
        let menu = fixture.menu(&users, Some(&config), &[users.clone(), orders.clone(), sales_users.clone()]);
        assert_eq!(count_of(&menu).as_deref(), Some("3"));
        // A view in the selection is not a data export target.
        let view = db_node("c1:db:public:v", "view");
        let menu = fixture.menu(&users, Some(&config), &[users.clone(), orders.clone(), view]);
        assert_eq!(count_of(&menu).as_deref(), Some("2"));
        // Another database drops out: 2 tables of `db` plus 1 of `other` count 2, not 1.
        let other = table_in("c1:other:public:t", "other", "public");
        let menu = fixture.menu(&users, Some(&config), &[users.clone(), orders.clone(), other.clone()]);
        assert_eq!(count_of(&menu).as_deref(), Some("2"));
        // A lone table, or a selection without the clicked row, is the plain label.
        let menu = fixture.menu(&users, Some(&config), &[users.clone(), other]);
        assert_eq!(count_of(&menu).as_deref(), Some("contextMenu.exportData"));
        let menu = fixture.menu(&users, Some(&config), &[orders.clone(), sales_users]);
        assert_eq!(count_of(&menu).as_deref(), Some("contextMenu.exportData"));
        // Add to AI keeps its own count.
        let menu = fixture.menu(&users, Some(&config), &[users.clone(), orders]);
        assert!(menu.iter().any(|entry| entry.key.text_key() == "contextMenu.addToAiMultiple"));
    }

    /// The Export rows are real on a connection, database, schema, table and view (P3.8 Task 7).
    #[test]
    fn export_rows_enabled() {
        let mut fixture = Fixture::new();
        fixture.state.connected.insert("c1".into());
        let config = config("postgres");
        let connection = node("c1", "connection");
        assert_eq!(
            action_of(
                &fixture.menu(&connection, Some(&config), &[connection.clone()]),
                "contextMenu.exportAllDatabases"
            ),
            Some((MenuAction::ExportAllDatabases, true))
        );
        for kind in ["database", "schema"] {
            let row = db_node(&format!("c1:db:{kind}"), kind);
            assert_eq!(
                action_of(&fixture.menu(&row, Some(&config), &[row.clone()]), "contextMenu.exportDatabase"),
                Some((MenuAction::ExportDatabase, true)),
                "{kind}"
            );
        }
        for kind in ["table", "view"] {
            let row = db_node(&format!("c1:db:public:{kind}"), kind);
            let menu = fixture.menu(&row, Some(&config), &[row.clone()]);
            assert_eq!(action_of(&menu, "contextMenu.exportDatabase"), Some((MenuAction::ExportDatabase, true)));
            let parent =
                menu.iter().find(|entry| entry.key.text_key() == "contextMenu.exportData").expect("export data");
            assert!(parent.is_enabled() && parent.action == MenuAction::None, "{kind}");
            let children: Vec<(String, MenuAction, bool)> = parent
                .children
                .iter()
                .map(|child| (child.key.text_key().to_string(), child.action.clone(), child.is_enabled()))
                .collect();
            assert_eq!(
                children,
                [
                    ("CSV".to_string(), MenuAction::ExportData(ExportDataFormat::Csv), true),
                    ("JSON".to_string(), MenuAction::ExportData(ExportDataFormat::Json), true),
                    ("SQL INSERT".to_string(), MenuAction::ExportData(ExportDataFormat::Sql), true),
                    ("XLSX".to_string(), MenuAction::ExportData(ExportDataFormat::Xlsx), true),
                ]
            );
        }
        // The batch parent is enabled too.
        let a = table_in("c1:db:public:a", "db", "public");
        let b = table_in("c1:db:public:b", "db", "public");
        let menu = fixture.menu(&a, Some(&config), &[a.clone(), b]);
        assert_eq!(action_of(&menu, "contextMenu.exportDataMultiple"), Some((MenuAction::None, true)));
    }

    /// P3.9 Task 4 (`RH:4587-4592`): Import Data is a real row where `can_import` holds (database,
    /// schema, group-tables, table) and absent on a view.
    #[test]
    fn import_rows_enabled_where_can_import() {
        let fixture = Fixture::new();
        let config = config("mysql");
        for kind in ["database", "schema", "group-tables", "table"] {
            let row = db_node(&format!("c1:db:public:{kind}"), kind);
            let menu = fixture.menu(&row, Some(&config), &[row.clone()]);
            assert_eq!(action_of(&menu, "contextMenu.importData"), Some((MenuAction::OpenTableImport, true)), "{kind}");
        }
        let view = db_node("c1:db:public:v", "view");
        let menu = fixture.menu(&view, Some(&config), &[view.clone()]);
        assert_eq!(action_of(&menu, "contextMenu.importData"), None, "a view has no import row");
    }

    /// Review Focus 5: the Mongo collection's import / export rows keep their `p5` tag, and a database
    /// the all-databases dialog excludes shows no Export All Databases.
    #[test]
    fn mongo_collection_export_rows_stay_disabled() {
        let fixture = Fixture::new();
        let mongo = config("mongodb");
        let collection = db_node("c1:db:people", "mongo-collection");
        let menu = fixture.menu(&collection, Some(&mongo), &[collection.clone()]);
        let tagged = Some((MenuAction::Unbuilt("p5:mongo-import-export"), false));
        assert_eq!(action_of(&menu, "contextMenu.exportData"), tagged);
        assert_eq!(action_of(&menu, "CSV"), tagged);
        assert_eq!(action_of(&menu, "NDJSON"), tagged);
        assert!(flatten(&menu).iter().all(|entry| !matches!(entry.action, MenuAction::ExportData(_))));
        let connection = node("c1", "connection");
        let menu = fixture.menu(&connection, Some(&mongo), &[connection.clone()]);
        assert_eq!(action_of(&menu, "contextMenu.exportAllDatabases"), None);
    }

    /// Review Focus 5: a VictoriaMetrics table exports CSV, JSON and XLSX, never SQL INSERT.
    #[test]
    fn victoriametrics_export_has_no_sql_insert() {
        let fixture = Fixture::new();
        let config = config("victoriametrics");
        let table = db_node("c1:db:up", "table");
        let menu = fixture.menu(&table, Some(&config), &[table.clone()]);
        let export = menu.iter().find(|entry| entry.key.text_key() == "contextMenu.exportData").expect("export data");
        let labels: Vec<&str> = export.children.iter().map(|child| child.key.text_key()).collect();
        assert_eq!(labels, ["CSV", "JSON", "XLSX"]);
    }

    #[test]
    fn later_phase_entries_are_disabled() {
        let mut fixture = Fixture::new();
        // A cross-context table copy (R7): the table row shows Copy Table and Paste Table, the folder
        // its Paste Table, both built (the hand-off opens a transfer, P3.9 Task 8).
        fixture.table_paste =
            TablePasteMenu { state: Some(TableClipboardMenuState::CopyAndPaste), can_paste: false, can_transfer: true };
        let mut state = Fixture::new();
        state.state.connected.insert("c1".into());
        // Every Unbuilt entry carries a `plan:what` tag and is drawn disabled until its plan lands
        // (the P2.4 ones follow `P2_4_ENTRIES_BUILT`); `enabled` stays Vue's own state, which only
        // the empty history child and a pasted file without a clipboard turn off.
        fn walk(entries: &[MenuEntry], seen: &mut Vec<(String, bool, bool, String)>) {
            for entry in entries {
                if let MenuAction::Unbuilt(tag) = &entry.action {
                    assert!(tag.contains(':'), "tag {tag}");
                    seen.push((entry.key.text_key().to_string(), entry.enabled, entry.is_enabled(), tag.to_string()));
                }
                walk(&entry.children, seen);
            }
        }
        let config = config("postgres");
        let mut seen = Vec::new();
        let connection = node("c1", "connection");
        walk(&state.menu(&connection, Some(&config), &[connection.clone()]), &mut seen);
        let database = db_node("c1:db", "database");
        walk(&fixture.menu(&database, Some(&config), &[database.clone()]), &mut seen);
        let mut table = db_node("c1:db:public:orders", "table");
        table.schema = Some("public".into());
        table.table_name = Some("orders".into());
        walk(&fixture.menu(&table, Some(&config), &[table.clone()]), &mut seen);
        let mut folder = db_node("c1:db:public:__tables", "group-tables");
        folder.schema = Some("public".into());
        walk(&fixture.menu(&folder, Some(&config), &[folder.clone()]), &mut seen);
        // The lineage entry lives on a column row only: walk one, so the `p4:lineage` check below can fail.
        let mut column = db_node("c1:db:public:orders:id", "column");
        column.table_name = Some("orders".into());
        column.label = "id (int)".into();
        let column_entries = fixture.menu(&column, Some(&config), &[column.clone()]);
        assert!(
            column_entries.iter().any(|entry| entry.action == MenuAction::OpenFieldLineage),
            "the column row carries the built Field Lineage entry"
        );
        walk(&column_entries, &mut seen);
        // The tags no P3 plan enables (P6) are all walked, so the checks below cover them whatever an
        // earlier plan enables meanwhile. The transfer paste rows are built (P3.9 Task 8): no tag.
        let tags: std::collections::HashSet<&str> = seen.iter().map(|(_, _, _, tag)| tag.as_str()).collect();
        for tag in [
            "p6:add-to-ai",
            "p6:sql-history",
            "p6:user-admin",
            "p6:process-list",
            "p6:server-dashboard",
            "p6:scheduled-backups",
        ] {
            assert!(tags.contains(tag), "{tag} is walked: {tags:?}");
        }
        // P4.5 Task 5 built the diagram and lineage entries: neither tag is left.
        assert!(!tags.contains("p4:er-diagram") && !tags.contains("p4:lineage"), "P4.5 left no tag: {tags:?}");
        let p39 = format!("p{}.9:", 3);
        assert!(tags.iter().all(|tag| !tag.starts_with(&p39)), "P3.9 left no tag: {tags:?}");
        for (key, enabled, usable, tag) in &seen {
            let vue_disabled = key == "contextMenu.noSqlHistory" || key == "savedSql.pasteFile";
            assert_eq!(*enabled, !vue_disabled, "{key}");
            let target_exists = tag.starts_with("p2.4:") && P2_4_ENTRIES_BUILT;
            assert_eq!(*usable, *enabled && target_exists, "{key} ({tag})");
        }
    }

    /// New Query and Generate SQL > SELECT / INSERT / UPDATE / DELETE are real actions (P2.4);
    /// Generate SQL > DDL waits for the formatter (P2.8, ruling R1) and the saved SQL entries for the
    /// SQL library (P2.7).
    #[test]
    fn p2_4_entries_are_real_and_ddl_stays_disabled() {
        let fixture = Fixture::new();
        let config = config("postgres");
        let table = db_node("c1:db:public:orders", "table");
        let entries = fixture.menu(&table, Some(&config), &[table.clone()]);
        let new_query = entries.iter().find(|entry| entry.key.text_key() == "contextMenu.newQuery").expect("New Query");
        assert_eq!(new_query.action, MenuAction::NewQuery);
        assert!(new_query.is_enabled());
        let generate =
            entries.iter().find(|entry| entry.key.text_key() == "contextMenu.generateSql").expect("Generate SQL");
        assert!(generate.is_enabled());
        let actions: Vec<(String, MenuAction, bool)> = generate
            .children
            .iter()
            .map(|child| (child.key.text_key().to_string(), child.action.clone(), child.is_enabled()))
            .collect();
        assert_eq!(
            actions,
            [
                ("SELECT".to_string(), MenuAction::GenerateSql(GenerateSql::Select), true),
                ("INSERT".to_string(), MenuAction::GenerateSql(GenerateSql::Insert), true),
                ("UPDATE".to_string(), MenuAction::GenerateSql(GenerateSql::Update), true),
                ("DELETE".to_string(), MenuAction::GenerateSql(GenerateSql::Delete), true),
                ("DDL".to_string(), MenuAction::GenerateSql(GenerateSql::Ddl), true),
            ]
        );
        let root = db_node("c1:db:__queries", "saved-sql-root");
        let entries = fixture.menu(&root, Some(&config), &[root.clone()]);
        let paste = entries.iter().find(|entry| entry.key.text_key() == "savedSql.pasteFile").expect("Paste File");
        assert!(!paste.is_enabled());
    }

    /// P2.6 Task 2: View Data and View in New Tab are real on tables and views.
    #[test]
    fn view_data_entries_are_real() {
        let fixture = Fixture::new();
        let config = config("postgres");
        for kind in ["table", "view"] {
            let node = db_node("c1:db:public:orders", kind);
            let entries = fixture.menu(&node, Some(&config), &[node.clone()]);
            let view = entries.iter().find(|entry| entry.key.text_key() == "contextMenu.viewData").expect("View Data");
            assert_eq!(view.action, MenuAction::ViewData);
            assert!(view.is_enabled());
            let new_tab =
                entries.iter().find(|entry| entry.key.text_key() == "contextMenu.openInNewDataTab").expect("New Tab");
            assert_eq!(new_tab.action, MenuAction::ViewDataInNewTab);
            assert!(new_tab.is_enabled());
        }
    }

    #[test]
    fn every_menu_key_is_translated() {
        use crate::i18n::{I18n, Locale};
        let i18n = I18n::new(Locale::En);
        let fixture = Fixture::new();
        let mut state = Fixture::new();
        state.state.connected.insert("c1".into());
        let mut missing = Vec::new();
        let mut check = |entries: &[MenuEntry]| {
            fn walk(entries: &[MenuEntry], i18n: &I18n, missing: &mut Vec<String>) {
                for entry in entries {
                    match &entry.key {
                        MenuLabel::Key(key) | MenuLabel::KeyArgs(key, _)
                            if !key.is_empty() && i18n.lookup(key).is_none() =>
                        {
                            missing.push(key.to_string())
                        }
                        _ => {}
                    }
                    walk(&entry.children, i18n, missing);
                }
            }
            walk(entries, &i18n, &mut missing);
        };
        for db in
            ["mysql", "postgres", "sqlite", "sqlserver", "oracle", "mongodb", "redis", "elasticsearch", "clickhouse"]
        {
            let config = config(db);
            let connection = node("c1", "connection");
            check(&state.menu(&connection, Some(&config), &[connection.clone()]));
            for kind in [
                "database",
                "schema",
                "table",
                "view",
                "materialized_view",
                "procedure",
                "function",
                "trigger",
                "event",
                "sequence",
                "job",
                "package",
                "type",
                "extension",
                "group-tables",
                "group-views",
                "group-procedures",
                "group-functions",
                "group-triggers",
                "group-events",
                "group-extensions",
                "mongo-collection",
                "redis-db",
                "mongo-db",
                "elasticsearch-index",
                "dynamodb-table",
                "user-admin",
                "saved-sql-file",
                "saved-sql-root",
            ] {
                let mut target = db_node(&format!("c1:db:{kind}"), kind);
                target.table_name = Some("t".into());
                check(&fixture.menu_with(&target, Some(&config), &[target.clone()], false, true));
            }
            for kind in ["column", "index", "fkey", "trigger"] {
                let mut target = db_node(&format!("c1:db:t:{kind}"), kind);
                target.table_name = Some("t".into());
                check(&fixture.menu(&target, Some(&config), &[target.clone()]));
            }
        }
        missing.sort();
        missing.dedup();
        // Vue itself has no `contextMenu.copyDdl` message (the entry shows its key); ours does the same.
        missing.retain(|key| key != "contextMenu.copyDdl");
        assert!(missing.is_empty(), "keys missing from the locale: {missing:?}");
    }

    fn flatten(entries: &[MenuEntry]) -> Vec<&MenuEntry> {
        let mut out = Vec::new();
        for entry in entries {
            out.push(entry);
            out.extend(flatten(&entry.children));
        }
        out
    }

    /// The action and the usable state of the first entry keyed `key`.
    fn action_of(entries: &[MenuEntry], key: &str) -> Option<(MenuAction, bool)> {
        flatten(entries)
            .into_iter()
            .find(|entry| entry.key.text_key() == key)
            .map(|e| (e.action.clone(), e.is_enabled()))
    }

    /// P3.4 Task 9 (R8): Edit Structure and Create Table are real rows; HBase keeps its disabled tag.
    #[test]
    fn p3_4_structure_entries_are_real() {
        let fixture = Fixture::new();
        let postgres = config("postgres");
        let object = |action| Some((MenuAction::Object(action), true));

        let mut table = db_node("c1:db:users", "table");
        table.table_name = Some("users".into());
        let menu = fixture.menu(&table, Some(&postgres), &[table.clone()]);
        assert_eq!(action_of(&menu, "contextMenu.editStructure"), object(ObjectAction::EditStructure));

        let mut column = db_node("c1:db:users:id", "column");
        column.table_name = Some("users".into());
        let menu = fixture.menu(&column, Some(&postgres), &[column.clone()]);
        assert_eq!(action_of(&menu, "contextMenu.editColumn"), object(ObjectAction::EditStructure));
        let mut index = db_node("c1:db:users:idx", "index");
        index.table_name = Some("users".into());
        let menu = fixture.menu(&index, Some(&postgres), &[index.clone()]);
        assert_eq!(action_of(&menu, "contextMenu.editIndex"), object(ObjectAction::EditStructure));

        for (id, kind) in [("c1:db", "database"), ("c1:db:public", "schema"), ("c1:db:tables", "group-tables")] {
            let mut row = db_node(id, kind);
            if kind != "database" {
                row.schema = Some("public".into());
            }
            let menu = fixture.menu(&row, Some(&postgres), &[row.clone()]);
            assert_eq!(action_of(&menu, "contextMenu.createTable"), object(ObjectAction::CreateTable), "{kind}");
        }

        // HBase is not in Lite: the row stays, disabled, with its own tag.
        let hbase = config("hbase");
        let folder = db_node("c1:db:tables", "group-tables");
        let menu = fixture.menu(&folder, Some(&hbase), &[folder.clone()]);
        assert_eq!(
            action_of(&menu, "contextMenu.createTable"),
            Some((MenuAction::Unbuilt("lite:hbase"), false)),
            "hbase"
        );
        // No P3 tag of this plan is left in the source.
        let source = include_str!("menus.rs");
        for tag in ["create-table", "edit-structure"] {
            assert!(!source.contains(&format!("\"p{}:{tag}\"", 3)), "{tag}");
        }
    }

    /// P3.5 Task 2: the table and view View DDL rows run, with the label and icon they had.
    #[test]
    fn p3_5_view_ddl_rows_are_real() {
        let fixture = Fixture::new();
        let postgres = config("postgres");
        for kind in ["table", "view", "materialized_view"] {
            let mut node = db_node(&format!("c1:db:{kind}"), kind);
            node.table_name = Some("users".into());
            let menu = fixture.menu(&node, Some(&postgres), &[node.clone()]);
            let view_ddl = flatten(&menu).into_iter().find(|entry| entry.key.text_key() == "contextMenu.viewDdl");
            let entry = view_ddl.unwrap_or_else(|| panic!("{kind} has a View DDL row"));
            assert_eq!(entry.action, MenuAction::Object(ObjectAction::ViewDdl), "{kind}");
            assert!(entry.is_enabled(), "{kind}");
            assert_eq!(entry.icon, Some(IconName::FileCode), "{kind}");
        }
        let source = include_str!("menus.rs");
        assert!(!source.contains(&format!("\"p{}:view-ddl\"", 3)));
    }

    /// P3.5 Task 7: the source, open-mode and structure rows run, with the keys, icons and order they had;
    /// a PostgreSQL type row keeps its disabled Copy DDL tag.
    #[test]
    fn p3_5_entries_are_real() {
        let fixture = Fixture::new();
        let postgres = config("postgres");
        let object = |action| Some((MenuAction::Object(action), true));
        let menu_of = |kind: &str| {
            let mut node = db_node(&format!("c1:db:{kind}"), kind);
            // A trigger under a table is the index/fkey row (`RH:6163`); the source row is the schema one.
            if kind != "trigger" {
                node.table_name = Some("users".into());
            }
            fixture.menu(&node, Some(&postgres), &[node.clone()])
        };
        fn entry<'a>(menu: &'a [MenuEntry], key: &str) -> &'a MenuEntry {
            flatten(menu).into_iter().find(|entry| entry.key.text_key() == key).expect("the row")
        }

        for kind in ["view", "materialized_view"] {
            let menu = menu_of(kind);
            assert_eq!(action_of(&menu, "contextMenu.editView"), object(ObjectAction::EditView), "{kind}");
            assert_eq!(action_of(&menu, "contextMenu.viewSource"), object(ObjectAction::ViewSource), "{kind}");
            assert_eq!(action_of(&menu, "contextMenu.viewDdl"), object(ObjectAction::ViewDdl), "{kind}");
            assert_eq!(action_of(&menu, "contextMenu.changeOpenMode"), object(ObjectAction::ChangeOpenMode), "{kind}");
            let order: Vec<String> = menu.iter().map(|entry| entry.key.text_key().to_string()).collect();
            let at = |key: &str| order.iter().position(|candidate| candidate == key).unwrap();
            assert!(
                at("contextMenu.editView") < at("contextMenu.viewSource")
                    && at("contextMenu.viewSource") < at("contextMenu.viewDdl")
                    && at("contextMenu.viewDdl") < at("contextMenu.changeOpenMode"),
                "{kind}: {order:?}"
            );
        }
        let menu = menu_of("view");
        assert_eq!(entry(&menu, "contextMenu.editView").icon, Some(IconName::Pencil));
        assert_eq!(entry(&menu, "contextMenu.viewSource").icon, Some(IconName::CodeXml));
        assert_eq!(entry(&menu, "contextMenu.changeOpenMode").icon, Some(IconName::Settings2));

        for kind in ["procedure", "function", "sequence", "trigger", "package", "package-body", "job"] {
            let menu = menu_of(kind);
            assert_eq!(action_of(&menu, "contextMenu.viewSource"), object(ObjectAction::ViewSource), "{kind}");
            if kind != "job" {
                assert_eq!(
                    action_of(&menu, "contextMenu.changeOpenMode"),
                    object(ObjectAction::ChangeOpenMode),
                    "{kind}"
                );
            }
        }

        let menu = menu_of("table");
        assert_eq!(action_of(&menu, "contextMenu.exportStructure"), object(ObjectAction::ExportStructure));
        let parent = entry(&menu, "contextMenu.copyStructureAs");
        assert_eq!((parent.action.clone(), parent.is_enabled()), (MenuAction::None, true));
        assert_eq!(
            parent.children.iter().map(|child| (child.key.text_key(), child.action.clone())).collect::<Vec<_>>(),
            vec![
                ("contextMenu.copyStructureAsTsv", MenuAction::Object(ObjectAction::CopyStructureTsv)),
                ("contextMenu.copyStructureAsMarkdown", MenuAction::Object(ObjectAction::CopyStructureMarkdown)),
            ]
        );
        assert!(parent.children.iter().all(|child| child.icon.is_none() && child.is_enabled()));

        // A PostgreSQL type has no source: its Copy DDL stays the P3.6 row.
        let menu = menu_of("type");
        assert_eq!(action_of(&menu, "contextMenu.viewSource"), None);
        assert_eq!(action_of(&menu, "contextMenu.copyDdl"), Some((MenuAction::Unbuilt("p3:custom-type-ddl"), false)));

        // No P3 tag of this plan is left in the source.
        let source = include_str!("menus.rs");
        for tag in ["object-source", "view-ddl", "change-open-mode", "copy-structure", "export-structure"] {
            assert!(!source.contains(&format!("\"p{}:{tag}\"", 3)), "{tag}");
        }
    }

    /// P3.2 Task 1: the single drop, truncate, empty and vacuum rows run (`RH:6051-6116`, `:6230`, `:6245`);
    /// several selected tables switch them to the batch actions (`RH:6409-6420`), built by Task 3.
    #[test]
    fn p3_2_single_entries_are_real() {
        let fixture = Fixture::new();
        let postgres = config("postgres");
        let mut table = db_node("c1:db:users", "table");
        table.table_name = Some("users".into());
        let menu = fixture.menu(&table, Some(&postgres), &[table.clone()]);
        let object = |action| Some((MenuAction::Object(action), true));
        assert_eq!(action_of(&menu, "contextMenu.vacuumTable"), object(ObjectAction::Vacuum));
        assert_eq!(action_of(&menu, "contextMenu.truncateTable"), object(ObjectAction::Truncate));
        assert_eq!(action_of(&menu, "contextMenu.emptyTable"), object(ObjectAction::Empty));
        assert_eq!(action_of(&menu, "contextMenu.dropTable"), object(ObjectAction::DropTable));
        // The keys, icons and shortcuts are unchanged.
        let drop = flatten(&menu).into_iter().find(|e| e.key.text_key() == "contextMenu.dropTable").unwrap();
        assert_eq!(
            (drop.icon, drop.shortcut.as_deref(), drop.destructive),
            (Some(IconName::Trash2), Some("Delete"), true)
        );

        // A read-only connection has no VACUUM.
        let mut read_only = postgres.clone();
        read_only.read_only = true;
        assert_eq!(
            action_of(&fixture.menu(&table, Some(&read_only), &[table.clone()]), "contextMenu.vacuumTable"),
            None
        );

        // Views, routines and events drop as objects.
        let view = db_node("c1:db:v", "view");
        assert_eq!(
            action_of(&fixture.menu(&view, Some(&postgres), &[view.clone()]), "contextMenu.dropView"),
            object(ObjectAction::DropObject)
        );
        let procedure = db_node("c1:db:p", "procedure");
        assert_eq!(
            action_of(&fixture.menu(&procedure, Some(&postgres), &[procedure.clone()]), "contextMenu.dropProcedure"),
            object(ObjectAction::DropObject)
        );
        let event = db_node("c1:db:e", "event");
        assert_eq!(
            action_of(&fixture.menu(&event, Some(&config("mysql")), &[event.clone()]), "contextMenu.dropObject"),
            object(ObjectAction::DropObject)
        );

        // Two selected tables: the batch actions (drawn disabled until Task 3 builds them).
        let mut orders = db_node("c1:db:orders", "table");
        orders.table_name = Some("orders".into());
        let menu = fixture.menu(&table, Some(&postgres), &[table.clone(), orders]);
        let batch = |action| Some((MenuAction::Object(action), ObjectAction::is_built(action)));
        assert_eq!(action_of(&menu, "contextMenu.batchDrop"), batch(ObjectAction::BatchDrop));
        assert_eq!(action_of(&menu, "contextMenu.batchTruncate"), batch(ObjectAction::BatchTruncate));
        assert_eq!(action_of(&menu, "contextMenu.batchEmpty"), batch(ObjectAction::BatchEmpty));
        assert_eq!(action_of(&menu, "contextMenu.dropTable"), None);
    }

    /// P3.2 Task 3: the AUTO_INCREMENT rows (single and batch) and the batch drop / truncate / empty rows
    /// are real and enabled.
    #[test]
    fn auto_increment_and_batch_entries_are_real() {
        let fixture = Fixture::new();
        let mysql = config("mysql");
        let mut users = db_node("c1:db:users", "table");
        users.table_name = Some("users".into());
        let menu = fixture.menu(&users, Some(&mysql), &[users.clone()]);
        assert_eq!(
            action_of(&menu, "contextMenu.mysqlAutoIncrement"),
            Some((MenuAction::Object(ObjectAction::AutoIncrement), true))
        );
        let mut orders = db_node("c1:db:orders", "table");
        orders.table_name = Some("orders".into());
        let menu = fixture.menu(&users, Some(&mysql), &[users.clone(), orders]);
        assert_eq!(
            action_of(&menu, "contextMenu.batchMysqlAutoIncrement"),
            Some((MenuAction::Object(ObjectAction::BatchAutoIncrement), true))
        );
        for (key, action) in [
            ("contextMenu.batchDrop", ObjectAction::BatchDrop),
            ("contextMenu.batchTruncate", ObjectAction::BatchTruncate),
            ("contextMenu.batchEmpty", ObjectAction::BatchEmpty),
        ] {
            assert_eq!(action_of(&menu, key), Some((MenuAction::Object(action), true)), "{key}");
        }
    }

    /// P3.2 Task 2: Rename on a table, a view and a routine opens the rename dialog (`RH:6040-6046`).
    #[test]
    fn rename_entries_are_real() {
        let fixture = Fixture::new();
        let postgres = config("postgres");
        let mut table = db_node("c1:db:users", "table");
        table.table_name = Some("users".into());
        let menu = fixture.menu(&table, Some(&postgres), &[table.clone()]);
        assert_eq!(
            action_of(&menu, "contextMenu.renameObject"),
            Some((MenuAction::Object(ObjectAction::Rename), true))
        );
        let function = db_node("c1:db:f", "function");
        let menu = fixture.menu(&function, Some(&postgres), &[function.clone()]);
        assert_eq!(
            action_of(&menu, "contextMenu.renameObject"),
            Some((MenuAction::Object(ObjectAction::Rename), true))
        );
    }

    /// P3.2 Task 4: Duplicate Structure on a table opens the name dialog (`RH:6091`).
    #[test]
    fn duplicate_structure_entry_is_real() {
        let fixture = Fixture::new();
        let postgres = config("postgres");
        let mut table = db_node("c1:db:users", "table");
        table.table_name = Some("users".into());
        let menu = fixture.menu(&table, Some(&postgres), &[table.clone()]);
        assert_eq!(
            action_of(&menu, "contextMenu.duplicateStructure"),
            Some((MenuAction::Object(ObjectAction::DuplicateStructure), true))
        );
    }

    /// P3.2 Task 7: the database and schema rows run (`RH:5402-5576`, `RH:5900-6010`); DuckDB "Create
    /// file" (R8) and MongoDB create database (P5) stay disabled.
    #[test]
    fn database_entries_are_real() {
        let fixture = Fixture::new();
        let object = |action| Some((MenuAction::Object(action), true));
        let connection = node("c1", "connection");
        let mysql = config("mysql");
        let menu = fixture.menu(&connection, Some(&mysql), &[connection.clone()]);
        assert_eq!(action_of(&menu, "contextMenu.createDatabase"), object(ObjectAction::CreateNamespace));
        let dameng = config("dameng");
        let menu = fixture.menu(&connection, Some(&dameng), &[connection.clone()]);
        assert_eq!(action_of(&menu, "contextMenu.createSchema"), object(ObjectAction::CreateNamespace));
        let mut sqlite = config("sqlite");
        sqlite.host = "/tmp/app.db".into();
        let menu = fixture.menu(&connection, Some(&sqlite), &[connection.clone()]);
        assert_eq!(action_of(&menu, "contextMenu.attachSqliteDatabase"), object(ObjectAction::CreateNamespace));
        let mut duckdb = config("duckdb");
        duckdb.host = "/tmp/app.duckdb".into();
        let menu = fixture.menu(&connection, Some(&duckdb), &[connection.clone()]);
        assert_eq!(
            action_of(&menu, "contextMenu.createDuckDbFile"),
            Some((MenuAction::Unbuilt("lite:duckdb-file"), false))
        );
        let mongo = config("mongodb");
        let menu = fixture.menu(&connection, Some(&mongo), &[connection.clone()]);
        assert_eq!(
            action_of(&menu, "contextMenu.createDatabase"),
            Some((MenuAction::Unbuilt("p5:mongo-database"), false))
        );

        let postgres = config("postgres");
        let database = db_node("c1:db", "database");
        let menu = fixture.menu(&database, Some(&postgres), &[database.clone()]);
        assert_eq!(
            action_of(&menu, "contextMenu.editDatabaseProperties"),
            object(ObjectAction::EditDatabaseProperties)
        );
        assert_eq!(action_of(&menu, "contextMenu.renameDatabase"), object(ObjectAction::RenameDatabase));
        assert_eq!(action_of(&menu, "contextMenu.createSchema"), object(ObjectAction::CreateSchema));
        assert_eq!(action_of(&menu, "contextMenu.dropDatabase"), object(ObjectAction::DropDatabase));
        let mut schema = db_node("c1:db:public", "schema");
        schema.schema = Some("public".into());
        let menu = fixture.menu(&schema, Some(&postgres), &[schema.clone()]);
        assert_eq!(action_of(&menu, "contextMenu.editSchemaComment"), object(ObjectAction::EditSchemaComment));
        assert_eq!(action_of(&menu, "contextMenu.dropSchema"), object(ObjectAction::DropSchema));
        let source = include_str!("menus.rs");
        for tag in [
            "create-database",
            "create-schema",
            "drop-database",
            "drop-schema",
            "rename-database",
            "edit-database-properties",
            "schema-comment",
        ] {
            assert!(!source.contains(&format!("\"p{}:{tag}\"", 3)), "{tag} still has a P3 tag");
        }
    }

    /// The table clipboard as the view computes it for `target` (`treeTableClipboardMenuItems`).
    fn clipboard_menu(
        entries: &[crate::objects::clipboard::TableClipboardEntry],
        target: &TreeNode,
        can_transfer: bool,
    ) -> TablePasteMenu {
        use crate::objects::clipboard::{
            table_clipboard_matches_target, table_clipboard_menu_state, ClipboardContext, TableClipboardEntry,
        };
        let context = ClipboardContext {
            connection_id: target.connection_id.clone().unwrap(),
            database: target.database.clone().unwrap(),
            schema: target.schema.clone(),
        };
        let row =
            TableClipboardEntry { context: context.clone(), table_name: target.label.clone(), table_comment: None };
        TablePasteMenu {
            state: Some(table_clipboard_menu_state(entries, &row, can_transfer)),
            can_paste: table_clipboard_matches_target(entries, Some(&context)),
            can_transfer,
        }
    }

    fn copied(database: &str, table: &str) -> crate::objects::clipboard::TableClipboardEntry {
        crate::objects::clipboard::TableClipboardEntry {
            context: crate::objects::clipboard::ClipboardContext {
                connection_id: "c1".into(),
                database: database.into(),
                schema: None,
            },
            table_name: table.into(),
            table_comment: None,
        }
    }

    fn clipboard_keys(menu: &[MenuEntry]) -> Vec<(String, MenuAction, bool)> {
        menu.iter()
            .filter(|e| matches!(e.key.text_key(), "contextMenu.copyTable" | "contextMenu.pasteTable"))
            .map(|e| (e.key.text_key().to_string(), e.action.clone(), e.is_enabled()))
            .collect()
    }

    /// `RH:6326-6328`, state `paste`: the clipboard is this very table, so only Paste Table shows.
    #[test]
    fn table_menu_shows_paste_only_for_the_same_single_table() {
        let mut fixture = Fixture::new();
        let mysql = config("mysql");
        let mut table = db_node("c1:db:users", "table");
        table.table_name = Some("users".into());
        fixture.table_paste = clipboard_menu(&[copied("db", "users")], &table, false);
        assert_eq!(fixture.table_paste.state, Some(TableClipboardMenuState::Paste));
        let menu = fixture.menu(&table, Some(&mysql), &[table.clone()]);
        assert_eq!(
            clipboard_keys(&menu),
            [("contextMenu.pasteTable".to_string(), MenuAction::Object(ObjectAction::PasteTable), true)]
        );
        let paste = menu.iter().find(|e| e.key.text_key() == "contextMenu.pasteTable").unwrap();
        assert_eq!(paste.icon, Some(IconName::Clipboard));
        // Copy Table follows Duplicate Structure (RH:6091-6093).
        let keys = describe(&menu);
        let duplicate = keys.iter().position(|k| k == "contextMenu.duplicateStructure").unwrap();
        assert_eq!(keys[duplicate + 1], "contextMenu.pasteTable");
    }

    /// `RH:6328`, state `copy-and-paste`: another table of the same database shows both, Copy first.
    #[test]
    fn table_menu_shows_copy_and_paste_for_same_schema_clipboard() {
        let mut fixture = Fixture::new();
        let mysql = config("mysql");
        let mut table = db_node("c1:db:orders", "table");
        table.table_name = Some("orders".into());
        fixture.table_paste = clipboard_menu(&[copied("db", "users")], &table, false);
        let menu = fixture.menu(&table, Some(&mysql), &[table.clone()]);
        assert_eq!(
            clipboard_keys(&menu),
            [
                ("contextMenu.copyTable".to_string(), MenuAction::CopySelection, true),
                ("contextMenu.pasteTable".to_string(), MenuAction::Object(ObjectAction::PasteTable), true),
            ]
        );
        // VictoriaMetrics shows neither (`RH:6313`).
        let menu = fixture.menu(&table, Some(&config("victoriametrics")), &[table.clone()]);
        assert!(clipboard_keys(&menu).is_empty());
        // No clipboard at all: Copy Table only.
        let menu = Fixture::new().menu(&table, Some(&mysql), &[table.clone()]);
        assert_eq!(clipboard_keys(&menu), [("contextMenu.copyTable".to_string(), MenuAction::CopySelection, true)]);
    }

    /// A clipboard from another database that can be transferred shows an enabled Paste Table that
    /// hands the copied tables to the transfer (`RH:6312-6329`, `openTransferFromTreeClipboard`).
    #[test]
    fn cross_context_paste_row_is_enabled_for_transfer() {
        let mut fixture = Fixture::new();
        let mysql = config("mysql");
        let mut table = db_node("c1:db:orders", "table");
        table.table_name = Some("orders".into());
        fixture.table_paste = clipboard_menu(&[copied("archive", "users")], &table, true);
        assert_eq!(fixture.table_paste.state, Some(TableClipboardMenuState::CopyAndPaste));
        assert!(!fixture.table_paste.can_paste);
        let menu = fixture.menu(&table, Some(&mysql), &[table.clone()]);
        assert_eq!(
            clipboard_keys(&menu),
            [
                ("contextMenu.copyTable".to_string(), MenuAction::CopySelection, true),
                ("contextMenu.pasteTable".to_string(), MenuAction::TransferTreeClipboard, true),
            ]
        );
        // Without a transfer the other database's clipboard offers Copy only.
        fixture.table_paste = clipboard_menu(&[copied("archive", "users")], &table, false);
        let menu = fixture.menu(&table, Some(&mysql), &[table.clone()]);
        assert_eq!(clipboard_keys(&menu), [("contextMenu.copyTable".to_string(), MenuAction::CopySelection, true)]);
    }

    /// `RH:6345-6347`: the Tables folder shows Paste Table when the clipboard can paste or transfer here.
    #[test]
    fn folder_paste_row_follows_can_paste_or_transfer() {
        let mysql = config("mysql");
        let tables = db_node("c1:db:__tables", "group-tables");
        let paste_of = |table_paste: TablePasteMenu| {
            let mut fixture = Fixture::new();
            fixture.table_paste = table_paste;
            let menu = fixture.menu(&tables, Some(&mysql), &[tables.clone()]);
            menu.iter()
                .find(|e| e.key.text_key() == "contextMenu.pasteTable")
                .map(|e| (e.action.clone(), e.is_enabled()))
        };
        assert_eq!(paste_of(TablePasteMenu::default()), None);
        assert_eq!(
            paste_of(TablePasteMenu { state: None, can_paste: true, can_transfer: false }),
            Some((MenuAction::Object(ObjectAction::PasteTable), true))
        );
        assert_eq!(
            paste_of(TablePasteMenu { state: None, can_paste: false, can_transfer: true }),
            Some((MenuAction::TransferTreeClipboard, true))
        );
        // A saved SQL copy does not add Paste Table (it is not a table copy).
        let fixture = Fixture::new();
        let menu = fixture.menu_with(&tables, Some(&mysql), &[tables.clone()], false, true);
        assert!(!describe(&menu).contains(&"contextMenu.pasteTable".to_string()));
    }

    /// `RH:5767`, `:5781`: Paste SQL reads only the saved SQL copy, never the table clipboard.
    #[test]
    fn saved_sql_paste_entry_still_follows_saved_clipboard() {
        let queries = db_node("c1:db:__queries", "saved-sql-root");
        let mut fixture = Fixture::new();
        fixture.table_paste =
            TablePasteMenu { state: Some(TableClipboardMenuState::Paste), can_paste: true, can_transfer: true };
        let menu = fixture.menu(&queries, Some(&config("sqlite")), &[queries.clone()]);
        assert_eq!(keys(&menu), "savedSql.pasteFile!", "a table copy does not enable Paste SQL");
        let menu = fixture.menu_with(&queries, Some(&config("sqlite")), &[queries.clone()], false, true);
        assert!(menu[0].is_enabled());
        assert_eq!(menu[0].action, MenuAction::SavedSqlPaste);
    }

    /// P5.2 Task 3: Set Database Alias, Flush DB (destructive) and Instance Info are real, enabled rows.
    #[test]
    fn menu_entries_are_enabled_for_redis_db_and_connection() {
        let fixture = Fixture::new();
        let redis = config("redis");
        let row = db_node("c1:db0", "redis-db");
        let menu = fixture.menu(&row, Some(&redis), &[row.clone()]);
        assert_eq!(
            action_of(&menu, "redis.setDatabaseAlias"),
            Some((MenuAction::Redis(RedisMenuAction::SetAlias), true))
        );
        assert_eq!(action_of(&menu, "redis.flushDb"), Some((MenuAction::Redis(RedisMenuAction::FlushDb), true)));
        assert!(flatten(&menu).iter().any(|entry| entry.key.text_key() == "redis.flushDb" && entry.destructive));
        let mut state = Fixture::new();
        state.state.connected.insert("c1".into());
        let connection = node("c1", "connection");
        let menu = state.menu(&connection, Some(&redis), &[connection.clone()]);
        assert_eq!(
            action_of(&menu, "contextMenu.instanceInfo"),
            Some((MenuAction::Redis(RedisMenuAction::InstanceInfo), true))
        );
    }

    /// P5.5 Task 2: View Data is built for a `mongo-collection` row only; the other browser nodes keep the tag.
    #[test]
    fn view_data_is_enabled_for_mongo_collection_only() {
        let fixture = Fixture::new();
        let collection = db_node("c1:db:people", "mongo-collection");
        let menu = fixture.menu(&collection, Some(&config("mongodb")), &[collection.clone()]);
        assert_eq!(
            action_of(&menu, "contextMenu.viewData"),
            Some((MenuAction::Document(DocumentMenuAction::ViewData), true))
        );
        for (kind, db_type) in
            [("dynamodb-table", "dynamodb"), ("elasticsearch-index", "elasticsearch"), ("vector-collection", "milvus")]
        {
            let node = db_node(&format!("c1:db:{kind}"), kind);
            let menu = fixture.menu(&node, Some(&config(db_type)), &[node.clone()]);
            assert_eq!(
                action_of(&menu, "contextMenu.viewData"),
                Some((MenuAction::Unbuilt("p5:browser-data"), false)),
                "{kind}"
            );
        }
    }

    #[test]
    fn mongo_collection_menu_keeps_its_other_p5_rows_disabled() {
        let fixture = Fixture::new();
        let collection = db_node("c1:db:people", "mongo-collection");
        let menu = fixture.menu(&collection, Some(&config("mongodb")), &[collection.clone()]);
        for (key, tag) in [
            ("contextMenu.manageMongoIndexes", "p5:mongo-indexes"),
            ("contextMenu.renameObject", "p5:rename-collection"),
            ("contextMenu.cloneCollection", "p5:clone-collection"),
            ("contextMenu.dropCollection", "p5:drop-collection"),
            ("contextMenu.importData", "p5:mongo-import-export"),
        ] {
            assert_eq!(action_of(&menu, key), Some((MenuAction::Unbuilt(tag), false)), "{key}");
        }
        // Copy Name and New Query are the P2 rows, unchanged.
        assert!(matches!(action_of(&menu, "contextMenu.newQuery"), Some((_, true))));
    }

    /// R14: the Redis, MongoDB and Elasticsearch rows are P5, so a later P3 plan enabling a `p3:` tag
    /// cannot enable them.
    #[test]
    fn p5_entries_are_retagged() {
        let source = include_str!("menus.rs");
        // The Redis rows are built (P5.2 Task 3): their tags are gone.
        assert!(!source.contains("\"p5:redis\"") && !source.contains("\"p5:redis-instance-info\""));
        for tag in [
            "mongo-indexes",
            "rename-collection",
            "clone-collection",
            "drop-collection",
            "elasticsearch-index",
            "browser-data",
        ] {
            assert!(!source.contains(&format!("\"p{}:{tag}\"", 3)), "{tag} still has a P3 tag");
            assert!(source.contains(&format!("\"p5:{tag}\"")), "{tag}");
        }
        let fixture = Fixture::new();
        let mongo = config("mongodb");
        let collection = db_node("c1:db:people", "mongo-collection");
        let menu = fixture.menu(&collection, Some(&mongo), &[collection.clone()]);
        let import_export = Some((MenuAction::Unbuilt("p5:mongo-import-export"), false));
        assert_eq!(action_of(&menu, "contextMenu.importData"), import_export);
        assert_eq!(action_of(&menu, "contextMenu.exportData"), import_export);
        assert_eq!(action_of(&menu, "CSV"), import_export);
        assert_eq!(action_of(&menu, "NDJSON"), import_export);
        let database = db_node("c1:db", "mongo-db");
        let menu = fixture.menu(&database, Some(&mongo), &[database.clone()]);
        assert_eq!(
            action_of(&menu, "contextMenu.dropDatabase"),
            Some((MenuAction::Unbuilt("p5:drop-database"), false))
        );
        // Every remaining tag of those rows starts with `p5:`.
        for entry in flatten(&fixture.menu(&collection, Some(&mongo), &[collection.clone()])) {
            if let MenuAction::Unbuilt(tag) = &entry.action {
                assert!(tag.starts_with("p5:"), "{} ({tag})", entry.key.text_key());
            }
        }
    }

    /// Review C3: every P3 tag left in this file is owned by a P3.4–P3.9 plan (the allow-list names the
    /// plan per tag), so an orphan or stray tag fails. Nacos is P6; HBase and Xugu are not in Lite.
    /// The tags are assembled with `format!` so this test does not match itself.
    #[test]
    fn p3_tags_have_p3_owners() {
        let owned: Vec<(&str, &[&str])> = vec![
            // P3.6 builds its Copy DDL; the object-source, change-open-mode and structure tags are built.
            ("P3.6 (custom type)", &["custom-type-ddl"]),
            (
                "P3.6",
                &[
                    "create-view",
                    "database-browser",
                    "event",
                    "execute-procedure",
                    "extension-details",
                    "extensions",
                    "mysql-object-template",
                    "object-browser",
                ],
            ),
            // P3.8 built every tag it owned: sql-file (Task 2) and the export entries (Task 7). P3.9
            // built `import-data` (Task 4) and the transfer-paste rows (Task 8): P3.9 owns no tag.
        ];
        let allowed: std::collections::BTreeSet<String> =
            owned.iter().flat_map(|(_, tags)| tags.iter().map(|tag| format!("p{}:{tag}", 3))).collect();

        let source = include_str!("menus.rs");
        let needle = format!("\"p{}", 3);
        let found: std::collections::BTreeSet<String> = source
            .match_indices(&needle)
            .filter_map(|(at, _)| {
                let rest = &source[at + 1..];
                rest.find('"').map(|end| rest[..end].to_string())
            })
            .collect();
        assert_eq!(found, allowed, "every P3 tag has a P3 owner");
        for tag in ["\"p6:nacos\"", "\"lite:hbase\"", "\"lite:hbase-data\"", "\"lite:xugu\""] {
            assert!(source.contains(tag), "{tag}");
        }
    }

    /// P3.2 Task 8: Backup is real for a file SQLite connection, Restore only with an enabled SSH
    /// layer (`CM:180-190`, `CM:233`).
    #[test]
    fn backup_entry_is_real_for_a_file_sqlite() {
        let fixture = Fixture::new();
        let conn = node("c1", "connection");
        let mut sqlite = config("sqlite");
        sqlite.host = "/data/shop.db".into();
        let menu = fixture.menu(&conn, Some(&sqlite), &[conn.clone()]);
        assert_eq!(
            action_of(&menu, "contextMenu.backupSqliteDatabase"),
            Some((MenuAction::Object(ObjectAction::BackupSqlite), true))
        );
        assert_eq!(action_of(&menu, "contextMenu.restoreSqliteDatabase"), None);
    }

    #[test]
    fn restore_entry_needs_ssh() {
        let fixture = Fixture::new();
        let conn = node("c1", "connection");
        let mut sqlite = config("sqlite");
        sqlite.host = "/data/shop.db".into();
        sqlite.transport_layers = serde_json::from_value(serde_json::json!([
            { "type": "ssh", "id": "hop", "host": "jump.example.com", "enabled": true }
        ]))
        .unwrap();
        let menu = fixture.menu(&conn, Some(&sqlite), &[conn.clone()]);
        assert_eq!(
            action_of(&menu, "contextMenu.restoreSqliteDatabase"),
            Some((MenuAction::Object(ObjectAction::RestoreSqlite), true))
        );
    }

    /// Task 6 (`RH:2423-2459`, `RH:6409-6420`): the child drops are real rows, gated by capability.
    #[test]
    fn child_drop_entries_are_real() {
        let fixture = Fixture::new();
        let enabled = |action| Some((MenuAction::Object(action), true));
        let mysql = config("mysql");
        let mut column = db_node("c1:db:users:id", "column");
        column.table_name = Some("users".into());
        column.label = "id (int)".into();
        let menu = fixture.menu(&column, Some(&mysql), &[column.clone()]);
        assert_eq!(action_of(&menu, "contextMenu.dropColumn"), enabled(ObjectAction::DropTableChild));

        // ClickHouse can drop a column but has no `eff.dropIndex`: the index row has no drop entry.
        let clickhouse = config("clickhouse");
        let menu = fixture.menu(&column, Some(&clickhouse), &[column.clone()]);
        assert_eq!(action_of(&menu, "contextMenu.dropColumn"), enabled(ObjectAction::DropTableChild));
        let mut index = db_node("c1:db:users:idx", "index");
        index.table_name = Some("users".into());
        index.label = "idx (a)".into();
        assert_eq!(
            action_of(&fixture.menu(&index, Some(&clickhouse), &[index.clone()]), "contextMenu.dropIndex"),
            None
        );
        assert_eq!(
            action_of(&fixture.menu(&index, Some(&mysql), &[index.clone()]), "contextMenu.dropIndex"),
            enabled(ObjectAction::DropTableChild)
        );

        // A trigger row needs its table; the menu has no drop entry without one.
        let mut trigger = db_node("c1:db:users:trg", "trigger");
        trigger.label = "trg (BEFORE INSERT)".into();
        assert_eq!(
            action_of(&fixture.menu(&trigger, Some(&mysql), &[trigger.clone()]), "contextMenu.dropTrigger"),
            None
        );
        trigger.table_name = Some("users".into());
        assert_eq!(
            action_of(&fixture.menu(&trigger, Some(&mysql), &[trigger.clone()]), "contextMenu.dropTrigger"),
            enabled(ObjectAction::DropTableChild)
        );

        // Two indexes of one table form a batch (`RH:6414`), labelled `batchDropIndexes`.
        let mut second = db_node("c1:db:users:idx2", "index");
        second.table_name = Some("users".into());
        second.label = "idx2 (b)".into();
        let menu = fixture.menu(&index, Some(&mysql), &[index.clone(), second]);
        let batch =
            flatten(&menu).into_iter().find(|entry| entry.action == MenuAction::Object(ObjectAction::BatchDrop));
        assert!(batch.is_some_and(|entry| entry.enabled), "{}", keys(&menu));

        // The Mongo index drop stays a P5 row.
        let mut mongo = db_node("c1:db:people:idx_a", "index");
        mongo.table_name = Some("people".into());
        mongo.meta = Some(serde_json::json!({ "name": "idx_a" }));
        let menu = fixture.menu(&mongo, Some(&config("mongodb")), &[mongo.clone()]);
        assert_eq!(action_of(&menu, "contextMenu.dropIndex"), Some((MenuAction::Unbuilt("p5:mongo-indexes"), false)));
    }

    /// `tableChildDropObjectName` (`RH:2397-2403`): the label minus ` (a, b)`, `meta.name` first.
    #[test]
    fn drop_index_name_strips_paren_suffix() {
        let mut index = db_node("c1:db:users:idx_a", "index");
        index.table_name = Some("users".into());
        index.label = "idx_a (a, b)".into();
        assert_eq!(table_child_name(&index), "idx_a");
        index.meta = Some(serde_json::json!({ "name": "real_name" }));
        assert_eq!(table_child_name(&index), "real_name");
        // A foreign key keeps its whole label.
        let mut fkey = db_node("c1:db:users:fk", "fkey");
        fkey.label = "fk_users (x)".into();
        assert_eq!(table_child_name(&fkey), "fk_users (x)");
    }

    #[test]
    fn mongo_index_drop_stays_disabled() {
        let fixture = Fixture::new();
        let mut index = db_node("c1:db:people:idx_a", "index");
        index.table_name = Some("people".into());
        index.meta = Some(serde_json::json!({ "name": "idx_a" }));
        let menu = fixture.menu(&index, Some(&config("mongodb")), &[index.clone()]);
        assert_eq!(action_of(&menu, "contextMenu.dropIndex"), Some((MenuAction::Unbuilt("p5:mongo-indexes"), false)));
    }
}
