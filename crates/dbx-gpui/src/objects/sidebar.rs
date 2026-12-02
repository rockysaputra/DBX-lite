//! The pure half of the sidebar object actions (P3.2, ruling R1): which action a menu row, F2 or
//! Delete asks for, the [`ObjectOp`] a tree node maps to, the tabs a drop or a truncate touches,
//! and the [`GuardedSql`] a tree write runs. No GPUI types; the workspace orchestrator
//! (`workspace/object_actions`) and the Object Browser (P3.6) share it.
//!
//! Vue sources: `SidebarTreeRuntimeHost.vue` (`RH`), `useSidebarTableMutationRuntime.ts` (`TM`),
//! `queryStore.ts` (`QS`).

use dbx_core::db_admin_sql::{DatabaseObjectType, TableChildObjectType};
use dbx_core::models::connection::ConnectionConfig;
use serde_json::Value;

use super::ops::{ObjectOp, OpTarget, TableRef};
use crate::connections::rules::effective_database_type;
use crate::connections::timeout_inheritance::{global_timeouts, inheritance_for};
use crate::query::guarded::{GuardedSql, GuardedSqlMode};
use crate::settings::editor::EditorSettingsView;
use crate::sidebar::children::object_tree_node_schema;
use crate::sidebar::menus::{
    batch_drop_target_count, can_drop_database, can_drop_mongo_index, can_drop_schema, can_drop_table_child,
    can_rename_database, can_rename_object, table_child_name,
};
use crate::sidebar::node::{NodeType, TreeNode};
use crate::sql::completion::parse_database_type;
use crate::structure::capabilities::{structure_database_type, TableInfoTab};
use crate::structure_editor::tab::{StructureEditorTarget, StructureTabRequest, StructureTargetKind};
use crate::tabs::model::{TabId, TabMode, TabRecord};

/// What a sidebar row (or an Object Browser row, P3.6) asks the workspace to run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectAction {
    DropTable,
    DropObject,
    DropTableChild,
    BatchDrop,
    Truncate,
    BatchTruncate,
    Empty,
    BatchEmpty,
    Vacuum,
    // Task 3
    AutoIncrement,
    BatchAutoIncrement,
    // Tasks 2, 7
    Rename,
    RenameDatabase,
    // Tasks 4, 5
    DuplicateStructure,
    PasteTable,
    // Task 7
    CreateNamespace,
    CreateSchema,
    DropDatabase,
    DropSchema,
    EditDatabaseProperties,
    EditSchemaComment,
    // Task 8
    BackupSqlite,
    RestoreSqlite,
    // P3.4 Task 9 (R8)
    EditStructure,
    CreateTable,
    // P3.5 Task 2
    ViewDdl,
    // P3.5 Task 7
    ViewSource,
    EditView,
    ChangeOpenMode,
    ExportStructure,
    CopyStructureTsv,
    CopyStructureMarkdown,
}

impl ObjectAction {
    /// Whether the orchestrator runs it yet. A menu row carrying an action that is not built is drawn
    /// disabled (ruling F3); the task that builds an action adds it here.
    pub fn is_built(self) -> bool {
        matches!(
            self,
            ObjectAction::DropTable
                | ObjectAction::DropObject
                | ObjectAction::DropTableChild
                | ObjectAction::Truncate
                | ObjectAction::Empty
                | ObjectAction::Vacuum
                | ObjectAction::BatchDrop
                | ObjectAction::BatchTruncate
                | ObjectAction::BatchEmpty
                | ObjectAction::AutoIncrement
                | ObjectAction::BatchAutoIncrement
                | ObjectAction::Rename
                | ObjectAction::DuplicateStructure
                | ObjectAction::PasteTable
                | ObjectAction::BackupSqlite
                | ObjectAction::RestoreSqlite
                | ObjectAction::CreateNamespace
                | ObjectAction::CreateSchema
                | ObjectAction::DropDatabase
                | ObjectAction::DropSchema
                | ObjectAction::RenameDatabase
                | ObjectAction::EditDatabaseProperties
                | ObjectAction::EditSchemaComment
                | ObjectAction::EditStructure
                | ObjectAction::CreateTable
                | ObjectAction::ViewDdl
                | ObjectAction::ViewSource
                | ObjectAction::EditView
                | ObjectAction::ChangeOpenMode
                | ObjectAction::ExportStructure
                | ObjectAction::CopyStructureTsv
                | ObjectAction::CopyStructureMarkdown
        )
    }
}

/// `openStructureEditor` / `createTable` (`TR:152-170`, `RH:4473-4483`): the structure tab a sidebar row
/// opens. `None` without a connection or database, for a node that is not a table (or a column or
/// index of a table), and for a blank child name. Create Table keeps the node's schema, drops the
/// catalog and opens with an empty table name (create mode).
pub fn structure_request_for_node(node: &TreeNode, action: ObjectAction) -> Option<StructureTabRequest> {
    let connection_id = node.connection_id.clone().filter(|id| !id.is_empty())?;
    let database = node.database.clone().filter(|database| !database.is_empty())?;
    let request = |table_name: String,
                   initial_tab: Option<TableInfoTab>,
                   initial_target: Option<StructureEditorTarget>,
                   catalog: Option<String>| StructureTabRequest {
        connection_id: connection_id.clone(),
        database: database.clone(),
        schema: node.schema.clone(),
        catalog,
        table_name,
        initial_tab,
        initial_target,
    };
    match action {
        ObjectAction::CreateTable => Some(request(String::new(), None, None, None)),
        ObjectAction::EditStructure => match node.node_type {
            NodeType::Table => Some(request(node.label.clone(), None, None, node.catalog.clone())),
            NodeType::Column | NodeType::Index => {
                let table = node.table_name.clone()?;
                let name = table_child_name(node).trim().to_string();
                if name.is_empty() {
                    return None;
                }
                let (tab, kind) = if node.node_type == NodeType::Column {
                    (TableInfoTab::Columns, StructureTargetKind::Column)
                } else {
                    (TableInfoTab::Indexes, StructureTargetKind::Index)
                };
                Some(request(table, Some(tab), Some(StructureEditorTarget { kind, name }), node.catalog.clone()))
            }
            _ => None,
        },
        _ => None,
    }
}

/// `defaultSqliteBackupFileName` (`connectionFile.ts:59-66`): the source file's name with `.backup`
/// before its extension (`shop.db` becomes `shop.backup.db`). `:memory:` is `memory.db`; characters a
/// file name cannot hold become `_`, and trailing dots and spaces go.
pub fn default_sqlite_backup_file_name(config: &ConnectionConfig) -> String {
    let source = if !config.host.is_empty() {
        config.host.as_str()
    } else if !config.name.is_empty() {
        config.name.as_str()
    } else {
        "database"
    }
    .trim();
    let raw = if source.eq_ignore_ascii_case(":memory:") {
        "memory.db"
    } else {
        source.rsplit(['/', '\\']).find(|part| !part.is_empty()).unwrap_or("database.db")
    };
    let cleaned: String =
        raw.chars().map(|c| if "<>:\"/\\|?*".contains(c) || c.is_control() { '_' } else { c }).collect();
    let cleaned = cleaned.trim().trim_end_matches(['.', ' ']);
    let file_name = if cleaned.is_empty() { "database.db" } else { cleaned };
    match file_name.rfind('.') {
        Some(dot) if dot > 0 => format!("{}.backup{}", &file_name[..dot], &file_name[dot..]),
        _ => format!("{file_name}.backup.db"),
    }
}

/// The builders' facts for `config` with the effective database type (`databaseTypeForNode`,
/// `RH:653-655`): table admin, vacuum, child drop and rename.
pub fn op_target(config: &ConnectionConfig, identifier_quote: Option<String>) -> OpTarget {
    OpTarget {
        db_type: parse_database_type(effective_database_type(config)).unwrap_or(config.db_type),
        driver_profile: config.driver_profile.clone(),
        identifier_quote,
    }
}

/// The builders' facts for a drop object: the table-structure type (`tableStructureDatabaseTypeForNode`,
/// `RH:2379`, `RH:672-674`).
pub fn drop_object_target(config: &ConnectionConfig, identifier_quote: Option<String>) -> OpTarget {
    OpTarget {
        db_type: structure_database_type(config).unwrap_or(config.db_type),
        driver_profile: config.driver_profile.clone(),
        identifier_quote,
    }
}

/// `node.schema` + `node.label` (`tableAdminSqlOptionsForNode`, `TM:89-98`); `None` without a
/// connection or a database (`runDangerOperation`, `TM:475`: `node.database == null`).
pub fn table_ref(node: &TreeNode) -> Option<TableRef> {
    if node.connection_id.is_none() || node.database.is_none() {
        return None;
    }
    Some(TableRef { schema: node.schema.clone(), name: node.label.clone() })
}

fn table_node_ref(node: &TreeNode) -> Option<TableRef> {
    (node.node_type == NodeType::Table).then(|| table_ref(node)).flatten()
}

/// `confirmDropTable` (`TM:463-470`, `RH:2779-2787`).
pub fn drop_table_op(node: &TreeNode, cascade: bool) -> Option<ObjectOp> {
    Some(ObjectOp::DropTable { table: table_node_ref(node)?, cascade })
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.is_empty())
}

/// `dropObjectSqlOptionsForNode` (`RH:2376-2387`): views, materialized views, procedures, functions and
/// events; `objectName || label`, the routine signature. `confirmDropObject` needs a non-empty
/// database (`RH:3229`).
pub fn drop_object_op(node: &TreeNode) -> Option<ObjectOp> {
    let object_type = match node.node_type {
        NodeType::View => DatabaseObjectType::View,
        NodeType::MaterializedView => DatabaseObjectType::MaterializedView,
        NodeType::Procedure => DatabaseObjectType::Procedure,
        NodeType::Function => DatabaseObjectType::Function,
        NodeType::Event => DatabaseObjectType::Event,
        _ => return None,
    };
    node.connection_id.as_ref()?;
    non_empty(node.database.as_deref())?;
    let name = non_empty(node.object_name.as_deref()).unwrap_or(&node.label).to_string();
    let signature = node.extra.get("signature").and_then(Value::as_str).map(str::to_string);
    Some(ObjectOp::DropObject { object_type, schema: node.schema.clone(), name, signature })
}

/// `dropTableChildObjectSqlOptionsForNode` (`RH:2389-2434`), gated as the menu gates it
/// (`canDropTableChildObjectNode`: `dropColumn` / `dropIndex` for the effective type `eff`).
pub fn drop_child_op(node: &TreeNode, eff: Option<&str>) -> Option<ObjectOp> {
    if !can_drop_table_child(node, eff) {
        return None;
    }
    let object_type = match node.node_type {
        NodeType::Column => TableChildObjectType::Column,
        NodeType::Index => TableChildObjectType::Index,
        NodeType::Fkey => TableChildObjectType::ForeignKey,
        NodeType::Trigger => TableChildObjectType::Trigger,
        _ => return None,
    };
    Some(ObjectOp::DropChild {
        object_type,
        schema: node.schema.clone(),
        table_name: node.table_name.clone()?,
        name: table_child_name(node).trim().to_string(),
    })
}

/// `confirmTruncateTable` (`TM:507-520`, `RH:2805-2814`).
pub fn truncate_op(node: &TreeNode, cascade: bool) -> Option<ObjectOp> {
    Some(ObjectOp::Truncate { table: table_node_ref(node)?, cascade })
}

/// `confirmEmptyTable` (`TM:485-497`, `RH:2816-2823`).
pub fn empty_op(node: &TreeNode) -> Option<ObjectOp> {
    Some(ObjectOp::Empty { table: table_node_ref(node)? })
}

/// `vacuumTableSqlOptions` (`TM:176-184`).
pub fn vacuum_op(node: &TreeNode, full: bool, analyze: bool) -> Option<ObjectOp> {
    Some(ObjectOp::Vacuum { table: table_node_ref(node)?, full, analyze })
}

/// Whether `selection` holds the active row among several (`selected.length > 1 && selected.some(...)`).
fn multi_with_active(active: &TreeNode, selection: &[TreeNode]) -> bool {
    selection.len() > 1 && selection.iter().any(|node| node.id == active.id)
}

/// The non-connection half of `requestDeleteSelectedNode` (`RH:1411-1453`):
/// - `requestDropSelectedNodes` (`RH:2969-2977`): several selected rows drop as a batch when they form
///   one, else nothing drops (the single drop is skipped);
/// - `requestDropSelectedNode` (`RH:2979-2997`): a table, then a view / procedure / function (never a
///   materialized view or an event), then a droppable child. The Mongo index drop is P5 (R14);
/// - then Drop Database (`canDropDatabase`), then Drop Schema (`canDropSchema`). The Mongo / Milvus
///   database and collection drops are P5.
pub fn delete_key_action(
    active: &TreeNode,
    selection: &[TreeNode],
    config: Option<&ConnectionConfig>,
) -> Option<ObjectAction> {
    if multi_with_active(active, selection) {
        if batch_drop_target_count(active, config, selection) > 0 {
            return Some(ObjectAction::BatchDrop);
        }
    } else {
        match active.node_type {
            NodeType::Table => return Some(ObjectAction::DropTable),
            NodeType::View | NodeType::Procedure | NodeType::Function => return Some(ObjectAction::DropObject),
            _ if can_drop_mongo_index(active, config) => return None,
            _ if can_drop_table_child(active, config.map(effective_database_type)) => {
                return Some(ObjectAction::DropTableChild)
            }
            _ => {}
        }
    }
    if can_drop_database(active, config) {
        return Some(ObjectAction::DropDatabase);
    }
    if can_drop_schema(active, config) {
        return Some(ObjectAction::DropSchema);
    }
    None
}

/// `requestRenameSelectedNode` (`RH:1343-1372`) without the connection, group and saved-SQL branches
/// (the tree handles them) and the Mongo collection (P5): Rename Database, then Rename.
pub fn rename_key_action(
    active: &TreeNode,
    selection: &[TreeNode],
    config: Option<&ConnectionConfig>,
) -> Option<ObjectAction> {
    if multi_with_active(active, selection) {
        return None;
    }
    if can_rename_database(active, config) {
        return Some(ObjectAction::RenameDatabase);
    }
    if can_rename_object(active, config) {
        return Some(ObjectAction::Rename);
    }
    None
}

/// `DroppedTableObjectTarget` (`RH:2656-2670`, `QS:3899-3919`).
#[derive(Clone, Debug, PartialEq)]
pub struct DroppedObjectTarget {
    pub connection_id: String,
    pub database: String,
    /// `[node.schema, connectionObjectTreeNodeSchema(...)]`; `None` and `""` are the same schema.
    pub schema_candidates: Vec<Option<String>>,
    pub name: String,
    /// `TABLE`, `VIEW` or `MATERIALIZED_VIEW`.
    pub object_type: DatabaseObjectType,
}

/// `TableDataRefreshTarget` (`RH:2672-2683`, `QS:3921-3928`).
#[derive(Clone, Debug, PartialEq)]
pub struct TableRefreshTarget {
    pub connection_id: String,
    pub database: String,
    pub schema_candidates: Vec<Option<String>>,
    pub catalog: Option<String>,
    pub name: String,
}

/// `closeDroppedTableObjectTabsForNode` (`RH:2656-2670`): tables, views and materialized views with a
/// connection and a non-empty database.
pub fn dropped_object_target(node: &TreeNode, config: &ConnectionConfig) -> Option<DroppedObjectTarget> {
    let object_type = match node.node_type {
        NodeType::Table => DatabaseObjectType::Table,
        NodeType::View => DatabaseObjectType::View,
        NodeType::MaterializedView => DatabaseObjectType::MaterializedView,
        _ => return None,
    };
    let connection_id = node.connection_id.clone()?;
    let database = non_empty(node.database.as_deref())?.to_string();
    let data_tab_schema = object_tree_node_schema(config, &database, node.schema.as_deref());
    Some(DroppedObjectTarget {
        connection_id,
        database,
        schema_candidates: vec![node.schema.clone(), data_tab_schema],
        name: node.label.clone(),
        object_type,
    })
}

/// `tableDataRefreshTargetForNode` (`RH:2672-2683`).
pub fn table_refresh_target(node: &TreeNode, config: &ConnectionConfig) -> Option<TableRefreshTarget> {
    let connection_id = node.connection_id.clone()?;
    let database = non_empty(node.database.as_deref())?.to_string();
    let data_tab_schema = object_tree_node_schema(config, &database, node.schema.as_deref());
    Some(TableRefreshTarget {
        connection_id,
        database,
        schema_candidates: vec![node.schema.clone(), data_tab_schema],
        catalog: node.catalog.clone(),
        name: node.label.clone(),
    })
}

/// `normalizeOptionalSchema` (`QS:208-210`).
fn normalize_schema(schema: Option<&str>) -> &str {
    schema.map(str::trim).unwrap_or_default()
}

fn schema_matches(candidates: &[Option<String>], schema: Option<&str>) -> bool {
    let schema = normalize_schema(schema);
    candidates.iter().any(|candidate| normalize_schema(candidate.as_deref()) == schema)
}

fn table_meta(tab: &TabRecord) -> Option<&serde_json::Map<String, Value>> {
    tab.extra.get("tableMeta").and_then(Value::as_object)
}

/// `tableMetaForDataTab(tab).tableName` (`tableDataTabMeta.ts:29-40`): the stored table name, trimmed.
/// GPUI tabs always carry it, so the title fallback is not needed.
fn data_tab_table_name(tab: &TabRecord) -> Option<&str> {
    let meta_name = table_meta(tab).and_then(|meta| meta.get("tableName")).and_then(Value::as_str);
    non_empty(tab.table_name.as_deref().or(meta_name).map(str::trim))
}

/// `tableMeta.schema ?? tab.schema`.
fn data_tab_schema(tab: &TabRecord) -> Option<&str> {
    table_meta(tab).and_then(|meta| meta.get("schema")).and_then(Value::as_str).or(tab.schema.as_deref())
}

/// `tableMeta.catalog`, else the tab's catalog (GPUI keeps it on the tab).
fn data_tab_catalog(tab: &TabRecord) -> Option<&str> {
    table_meta(tab).and_then(|meta| meta.get("catalog")).and_then(Value::as_str).or(tab.catalog.as_deref())
}

/// `tabMatchesDroppedTableObject` (`QS:3899-3919`): same connection and database; a data tab of the
/// name in one of the candidate schemas; a structure tab only for a TABLE (`structureTableName`).
pub fn tab_matches_dropped_object(tab: &TabRecord, target: &DroppedObjectTarget) -> bool {
    if tab.connection_id != target.connection_id || tab.database != target.database {
        return false;
    }
    let table = target.object_type == DatabaseObjectType::Table;
    match &tab.mode {
        TabMode::Other(mode) if mode == "hbase" => table && tab.sql == target.name,
        TabMode::Data => {
            data_tab_table_name(tab) == Some(target.name.as_str())
                && schema_matches(&target.schema_candidates, data_tab_schema(tab))
        }
        TabMode::Structure if table => {
            let name = tab.extra.get("structureTableName").and_then(Value::as_str).unwrap_or_default();
            name == target.name && schema_matches(&target.schema_candidates, tab.schema.as_deref())
        }
        _ => false,
    }
}

/// `tabMatchesTableDataRefreshTarget` (`QS:3921-3928`): data tabs only, and the catalog must match.
pub fn tab_matches_refresh_target(tab: &TabRecord, target: &TableRefreshTarget) -> bool {
    if tab.mode != TabMode::Data || tab.connection_id != target.connection_id || tab.database != target.database {
        return false;
    }
    if data_tab_table_name(tab) != Some(target.name.as_str()) {
        return false;
    }
    if data_tab_catalog(tab).unwrap_or_default() != target.catalog.as_deref().unwrap_or_default() {
        return false;
    }
    schema_matches(&target.schema_candidates, data_tab_schema(tab))
}

/// `queryTimeoutSecsForConnection(config, globalQueryTimeoutSecs)` (`lib/sql/queryTimeout.ts:27-34`,
/// `RH:3052`): the global value when the connection inherits it, else the connection's own.
pub fn tree_node_timeout_secs(config: &ConnectionConfig, settings: &EditorSettingsView) -> u64 {
    if inheritance_for(&config.id, settings).query {
        global_timeouts(settings).query_secs
    } else {
        config.query_timeout_secs
    }
}

/// R17: who started an object action. P3.6 sends `ObjectBrowser`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ActionOrigin {
    #[default]
    Sidebar,
    ObjectBrowser {
        tab_id: TabId,
    },
}

impl ActionOrigin {
    /// The production guard's source (`RH:3058`; the Object Browser's `production.sourceObjectBrowser`).
    pub fn production_source_key(&self) -> &'static str {
        match self {
            ActionOrigin::Sidebar => "production.sourceSidebar",
            ActionOrigin::ObjectBrowser { .. } => "production.sourceObjectBrowser",
        }
    }
}

/// `executeTreeNodeSqlWithProductionGuard` (`RH:3031-3070`) as a [`GuardedSql`]: `executeQuery` with
/// the connection's timeout, or `executeScript` when `script`.
pub fn tree_guarded_sql(
    config: &ConnectionConfig,
    database: &str,
    schema: Option<&str>,
    sql: String,
    script: bool,
    timeout_secs: u64,
    origin: &ActionOrigin,
) -> GuardedSql {
    GuardedSql {
        config: config.clone(),
        database: database.to_string(),
        schema: schema.map(str::to_string),
        sql,
        source_key: origin.production_source_key(),
        mode: if script { GuardedSqlMode::Script } else { GuardedSqlMode::Query { timeout_secs } },
    }
}

#[cfg(test)]
mod tests {
    use dbx_core::models::connection::DatabaseType;
    use serde_json::json;

    use super::*;
    use crate::tabs::model::TabRecord;

    #[test]
    fn default_backup_name_matches_vue() {
        let named = |host: &str| -> String {
            let mut c = config("sqlite");
            c.host = host.to_string();
            default_sqlite_backup_file_name(&c)
        };
        assert_eq!(named("/a/b/shop.db"), "shop.backup.db");
        assert_eq!(named(":memory:"), "memory.backup.db");
        assert_eq!(named("noext"), "noext.backup.db");
        assert_eq!(named("a<b>.db"), "a_b_.backup.db");
        assert_eq!(named("name."), "name.backup.db");
        assert_eq!(named("C:\\data\\x.sqlite3"), "x.backup.sqlite3");
    }

    fn config(db_type: &str) -> ConnectionConfig {
        serde_json::from_value(json!({
            "id": "c1", "name": "Conn", "db_type": db_type, "host": "db.example.com", "port": 1,
            "username": "root", "password": "", "database": null
        }))
        .unwrap()
    }

    fn node(id: &str, label: &str, node_type: NodeType) -> TreeNode {
        let mut node = TreeNode::new(id, label, node_type);
        node.connection_id = Some("c1".into());
        node.database = Some("db".into());
        node
    }

    fn data_tab(schema: Option<&str>, table: &str) -> TabRecord {
        let mut tab = TabRecord::blank("t1".into(), 0, "c1", "db", TabMode::Data);
        tab.schema = schema.map(str::to_string);
        tab.table_name = Some(table.into());
        tab.extra.insert("tableMeta".into(), json!({ "tableName": table, "schema": schema }));
        tab
    }

    fn structure_tab(schema: Option<&str>, table: &str) -> TabRecord {
        let mut tab = TabRecord::blank("s1".into(), 0, "c1", "db", TabMode::Structure);
        tab.schema = schema.map(str::to_string);
        tab.extra.insert("structureTableName".into(), json!(table));
        tab
    }

    #[test]
    fn drop_object_op_matches_vue_options() {
        let mut event = node("c1:db:__events:e", "e (label)", NodeType::Event);
        event.schema = Some("app".into());
        event.object_name = Some("nightly".into());
        assert_eq!(
            drop_object_op(&event),
            Some(ObjectOp::DropObject {
                object_type: DatabaseObjectType::Event,
                schema: Some("app".into()),
                name: "nightly".into(),
                signature: None,
            })
        );
        // `objectName || label`, and the routine signature.
        let mut function = node("c1:db:__functions:f", "f", NodeType::Function);
        function.extra.insert("signature".into(), json!("integer, text"));
        assert_eq!(
            drop_object_op(&function),
            Some(ObjectOp::DropObject {
                object_type: DatabaseObjectType::Function,
                schema: None,
                name: "f".into(),
                signature: Some("integer, text".into()),
            })
        );
        assert_eq!(drop_object_op(&node("c1:db:t", "t", NodeType::Table)), None);
        // `confirmDropObject` needs a database.
        let mut no_database = node("c1:v", "v", NodeType::View);
        no_database.database = Some(String::new());
        assert_eq!(drop_object_op(&no_database), None);
        // The drop object builds with the table-structure type; the others with the effective type.
        assert_eq!(drop_object_target(&config("mysql"), None).db_type, DatabaseType::Mysql);
        assert_eq!(op_target(&config("postgres"), Some("\"".into())).identifier_quote.as_deref(), Some("\""));
    }

    #[test]
    fn table_ops_need_a_table_with_a_database() {
        let table = node("c1:db:t", "t", NodeType::Table);
        let reference = TableRef { schema: None, name: "t".into() };
        assert_eq!(drop_table_op(&table, true), Some(ObjectOp::DropTable { table: reference.clone(), cascade: true }));
        assert_eq!(truncate_op(&table, false), Some(ObjectOp::Truncate { table: reference.clone(), cascade: false }));
        assert_eq!(empty_op(&table), Some(ObjectOp::Empty { table: reference.clone() }));
        assert_eq!(
            vacuum_op(&table, true, false),
            Some(ObjectOp::Vacuum { table: reference, full: true, analyze: false })
        );
        let mut detached = table.clone();
        detached.database = None;
        assert_eq!(table_ref(&detached), None);
        assert_eq!(drop_table_op(&node("c1:db:v", "v", NodeType::View), false), None);
    }

    #[test]
    fn delete_key_targets_match_vue() {
        let mysql = config("mysql");
        let postgres = config("postgres");
        let table = node("c1:db:t", "t", NodeType::Table);
        let single = |node: &TreeNode, config: &ConnectionConfig| {
            delete_key_action(node, std::slice::from_ref(node), Some(config))
        };
        assert_eq!(single(&table, &mysql), Some(ObjectAction::DropTable));
        for node_type in [NodeType::View, NodeType::Procedure, NodeType::Function] {
            assert_eq!(single(&node("c1:db:o", "o", node_type), &mysql), Some(ObjectAction::DropObject));
        }
        // `RH:2979-2997`: a materialized view and an event show the Delete shortcut but Delete does nothing.
        assert_eq!(single(&node("c1:db:m", "m", NodeType::MaterializedView), &postgres), None);
        assert_eq!(single(&node("c1:db:e", "e", NodeType::Event), &mysql), None);
        // A column of a type with `eff.dropColumn`.
        let mut column = node("c1:db:t:c", "c (int)", NodeType::Column);
        column.table_name = Some("t".into());
        assert_eq!(single(&column, &mysql), Some(ObjectAction::DropTableChild));
        assert_eq!(
            drop_child_op(&column, Some("mysql"))
                .map(|op| matches!(op, ObjectOp::DropChild { name, .. } if name == "c")),
            Some(true)
        );
        // Two selected tables with the active one among them.
        let other = node("c1:db:u", "u", NodeType::Table);
        assert_eq!(
            delete_key_action(&table, &[table.clone(), other.clone()], Some(&mysql)),
            Some(ObjectAction::BatchDrop)
        );
        // A mixed selection is no batch: nothing drops.
        let view = node("c1:db:v", "v", NodeType::View);
        assert_eq!(delete_key_action(&table, &[table.clone(), view], Some(&mysql)), None);
        // A database of a type with `raw.databaseCreate`; a PostgreSQL schema.
        let database = node("c1:db", "db", NodeType::Database);
        assert_eq!(single(&database, &mysql), Some(ObjectAction::DropDatabase));
        let mut schema = node("c1:db:public", "public", NodeType::Schema);
        schema.schema = Some("public".into());
        assert_eq!(single(&schema, &postgres), Some(ObjectAction::DropSchema));
        // A linked SQL Server node drops nothing.
        let sqlserver = config("sqlserver");
        let mut linked = node("c1:__linked_servers:srv:cat", "cat", NodeType::Database);
        linked.linked_server = Some("srv".into());
        linked.linked_catalog = Some("cat".into());
        assert_eq!(single(&linked, &sqlserver), None);
    }

    /// P3.4 Task 9, `TR:152-170` and `RH:4473-4483`.
    #[test]
    fn structure_request_for_node_matches_vue() {
        let mut table = node("c1:db:public:users", "users", NodeType::Table);
        table.schema = Some("public".into());
        table.catalog = Some("cat".into());
        let request = structure_request_for_node(&table, ObjectAction::EditStructure).unwrap();
        assert_eq!(
            (request.table_name.as_str(), request.schema.as_deref(), request.catalog.as_deref()),
            ("users", Some("public"), Some("cat"))
        );
        assert_eq!((request.initial_tab, request.initial_target.is_none()), (None, true));

        let mut column = node("c1:db:public:users:id", "id (int)", NodeType::Column);
        column.table_name = Some("users".into());
        column.schema = Some("public".into());
        column.meta = Some(json!({ "name": "id" }));
        let request = structure_request_for_node(&column, ObjectAction::EditStructure).unwrap();
        assert_eq!(request.table_name, "users");
        assert_eq!(request.initial_tab, Some(TableInfoTab::Columns));
        assert_eq!(
            request.initial_target,
            Some(StructureEditorTarget { kind: StructureTargetKind::Column, name: "id".into() })
        );

        let mut index = node("c1:db:users:idx", "idx_users", NodeType::Index);
        index.table_name = Some("users".into());
        let request = structure_request_for_node(&index, ObjectAction::EditStructure).unwrap();
        assert_eq!(request.initial_tab, Some(TableInfoTab::Indexes));
        assert_eq!(request.initial_target.map(|target| target.kind), Some(StructureTargetKind::Index));

        // A blank child name, a child without its table, and a node that is no table do nothing.
        let mut blank = index.clone();
        blank.label = "  ".into();
        assert!(structure_request_for_node(&blank, ObjectAction::EditStructure).is_none());
        let mut orphan = column.clone();
        orphan.table_name = None;
        assert!(structure_request_for_node(&orphan, ObjectAction::EditStructure).is_none());
        let view = node("c1:db:v", "v", NodeType::View);
        assert!(structure_request_for_node(&view, ObjectAction::EditStructure).is_none());
        let mut no_database = table.clone();
        no_database.database = None;
        assert!(structure_request_for_node(&no_database, ObjectAction::EditStructure).is_none());

        // Create Table: schema kept, catalog dropped, empty name (create mode).
        let request = structure_request_for_node(&table, ObjectAction::CreateTable).unwrap();
        assert_eq!(
            (request.table_name.as_str(), request.schema.as_deref(), request.catalog.as_deref()),
            ("", Some("public"), None)
        );
        assert!(request.initial_tab.is_none() && request.initial_target.is_none());
    }

    #[test]
    fn rename_key_targets_match_vue() {
        let postgres = config("postgres");
        let database = node("c1:db", "db", NodeType::Database);
        let rename = |node: &TreeNode, config: &ConnectionConfig| {
            rename_key_action(node, std::slice::from_ref(node), Some(config))
        };
        assert_eq!(rename(&database, &postgres), Some(ObjectAction::RenameDatabase));
        let mut read_only = postgres.clone();
        read_only.read_only = true;
        assert_eq!(rename(&database, &read_only), None);
        assert_eq!(rename(&node("c1:db:v", "v", NodeType::View), &config("mysql")), Some(ObjectAction::Rename));
        let a = node("c1:db:a", "a", NodeType::Table);
        let b = node("c1:db:b", "b", NodeType::Table);
        assert_eq!(rename_key_action(&a, &[a.clone(), b], Some(&config("mysql"))), None);
    }

    /// Review Focus 1: only the dropped object's own tabs match.
    #[test]
    fn dropped_tab_match_follows_schema_candidates() {
        let target = |candidates: Vec<Option<&str>>, object_type| DroppedObjectTarget {
            connection_id: "c1".into(),
            database: "db".into(),
            schema_candidates: candidates.into_iter().map(|c| c.map(str::to_string)).collect(),
            name: "users".into(),
            object_type,
        };
        let public = target(vec![Some("public")], DatabaseObjectType::Table);
        assert!(tab_matches_dropped_object(&data_tab(Some("public"), "users"), &public));
        assert!(!tab_matches_dropped_object(&data_tab(Some("audit"), "users"), &public));
        assert!(!tab_matches_dropped_object(&data_tab(Some("public"), "orders"), &public));
        let mut other_database = data_tab(Some("public"), "users");
        other_database.database = "other".into();
        assert!(!tab_matches_dropped_object(&other_database, &public));

        // SQLite: the tree row has no schema, the data tab carries `main`.
        let sqlite = target(vec![None, Some("main")], DatabaseObjectType::Table);
        assert!(tab_matches_dropped_object(&data_tab(Some("main"), "users"), &sqlite));
        assert!(tab_matches_dropped_object(&data_tab(None, "users"), &sqlite), "None == \"\"");
        assert!(!tab_matches_dropped_object(&data_tab(Some("aux"), "users"), &sqlite));

        // A structure tab only closes for a TABLE.
        assert!(tab_matches_dropped_object(&structure_tab(Some("public"), "users"), &public));
        let view = target(vec![Some("public")], DatabaseObjectType::View);
        assert!(!tab_matches_dropped_object(&structure_tab(Some("public"), "users"), &view));
        assert!(tab_matches_dropped_object(&data_tab(Some("public"), "users"), &view));
        let query = TabRecord::blank("q".into(), 0, "c1", "db", TabMode::Query);
        assert!(!tab_matches_dropped_object(&query, &public));

        // The candidates come from the node and the object-tree schema of its connection.
        let mut sqlite_table = node("c3:main:t", "users", NodeType::Table);
        sqlite_table.connection_id = Some("c1".into());
        sqlite_table.database = Some("main".into());
        let built = dropped_object_target(&sqlite_table, &config("sqlite")).unwrap();
        assert_eq!(built.schema_candidates, vec![None, Some("main".to_string())]);
    }

    /// Review Focus 1: a truncate refreshes only data tabs of the same table, schema and catalog.
    #[test]
    fn refresh_target_requires_catalog_match() {
        let target = TableRefreshTarget {
            connection_id: "c1".into(),
            database: "db".into(),
            schema_candidates: vec![Some("public".into())],
            catalog: Some("hive".into()),
            name: "users".into(),
        };
        let mut tab = data_tab(Some("public"), "users");
        assert!(!tab_matches_refresh_target(&tab, &target), "no catalog on the tab");
        tab.catalog = Some("hive".into());
        assert!(tab_matches_refresh_target(&tab, &target));
        tab.catalog = Some("iceberg".into());
        assert!(!tab_matches_refresh_target(&tab, &target));
        let no_catalog = TableRefreshTarget { catalog: None, ..target.clone() };
        assert!(tab_matches_refresh_target(&data_tab(Some("public"), "users"), &no_catalog));
        assert!(!tab_matches_refresh_target(&data_tab(Some("audit"), "users"), &no_catalog));
        // Structure tabs never refresh.
        assert!(!tab_matches_refresh_target(&structure_tab(Some("public"), "users"), &no_catalog));
    }

    #[test]
    fn timeout_secs_follows_inheritance() {
        let mut config = config("postgres");
        config.query_timeout_secs = 45;
        let mut settings = EditorSettingsView::defaults();
        assert_eq!(tree_node_timeout_secs(&config, &settings), 45);
        settings.set_raw("queryTimeoutInheritConnectionIds", json!(["c1"]));
        settings.set_raw("globalQueryTimeoutSecs", json!(120));
        assert_eq!(tree_node_timeout_secs(&config, &settings), 120);
        settings.set_raw("queryTimeoutInheritConnectionIds", json!(["other"]));
        assert_eq!(tree_node_timeout_secs(&config, &settings), 45);
    }

    #[test]
    fn tree_guarded_sql_uses_origin_source() {
        let config = config("postgres");
        let sidebar =
            tree_guarded_sql(&config, "db", Some("public"), "DROP TABLE t".into(), false, 30, &ActionOrigin::Sidebar);
        assert_eq!(sidebar.source_key, "production.sourceSidebar");
        assert_eq!(sidebar.mode, GuardedSqlMode::Query { timeout_secs: 30 });
        assert_eq!((sidebar.database.as_str(), sidebar.schema.as_deref()), ("db", Some("public")));
        let browser = ActionOrigin::ObjectBrowser { tab_id: "tab-1".into() };
        let script = tree_guarded_sql(&config, "db", None, "x".into(), true, 30, &browser);
        assert_eq!(script.source_key, "production.sourceObjectBrowser");
        assert_eq!(script.mode, GuardedSqlMode::Script);
        assert_eq!(ActionOrigin::default(), ActionOrigin::Sidebar);
    }
}
